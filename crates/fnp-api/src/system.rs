//! M3-C system surface: backup/restore (+rehearse, redacted
//! export), passphrase-sealed pairing export/import, diagnostic
//! bundle, Frigate profile two-way, update banner backend.
//! Endpoint paths mirror the Go build (`api/v1/v1_routes.go`,
//! `api/router.go`); every route sits behind the same auth gate
//! as the rest of `/api/` (see `auth_gate` in lib.rs).
//!
//! Uploads are raw request bodies (Go also accepted raw zip
//! bodies next to multipart): backup import/rehearse take the zip
//! bytes directly; sealed import takes the sealed bytes with the
//! passphrase in the `X-FNP-Passphrase` header so the binary body
//! stays untouched.

use crate::diag;
use crate::{AppState, error_response, lock};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value as JsonValue, json};
use std::path::PathBuf;

// ----------------------------------------------------------------
// Path derivation. The runtime owns the true data dir; until it
// passes it through `AppState::with_data_dir`, derivation is:
// explicit data_dir > $FN_DATA_DIR > config directory. Sources
// probe both directories (Go vs Rust layout), destinations are
// where the Rust engine reads.
// ----------------------------------------------------------------

pub struct SystemPaths {
    pub backup: fnp_store::backup::BackupPaths,
    pub sealed: fnp_store::sealed::SealedPaths,
    pub data_dir: PathBuf,
    pub state_dir: PathBuf,
    pub log_path: PathBuf,
}

pub fn system_paths(state: &AppState) -> Result<SystemPaths, Response> {
    let config_path = {
        let config = lock(&state.config);
        config.path.clone()
    };
    let Some(config_path) = config_path else {
        return Err(error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "config_path_unknown",
            "config file path is unknown (in-memory config); backup/diagnostics need a data directory",
        ));
    };
    let state_dir = config_path
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."));
    let data_dir = state
        .data_dir
        .clone()
        .or_else(|| std::env::var_os("FN_DATA_DIR").map(PathBuf::from))
        .unwrap_or_else(|| state_dir.clone());
    let alt = |primary: &PathBuf, other: PathBuf| -> Option<PathBuf> {
        if *primary != other { Some(other) } else { None }
    };
    let mute_file = data_dir.join("mute.json");
    let stats_file = data_dir.join("stats.json");
    let template_dir = data_dir.join("templates");
    let backup = fnp_store::backup::BackupPaths {
        config_file: config_path,
        state_dir: state_dir.clone(),
        mute_alt: alt(&mute_file, state_dir.join("mute.json")),
        mute_file,
        stats_alt: alt(&stats_file, state_dir.join("stats.json")),
        stats_file,
        template_alt: alt(&template_dir, state_dir.join("templates")),
        template_dir,
        backup_dir: state_dir.join("backups"),
    };
    // Pairing identity: the runtime resolves this once (same
    // directory the bridge reads); the probe below is only the
    // fallback for engine-less API use. Wherever it already
    // lives wins (data dir per SPEC §6.2, config dir in some Go
    // layouts).
    let homekit_dir = state.homekit_dir.clone().unwrap_or_else(|| {
        [data_dir.join("homekit"), state_dir.join("homekit")]
            .into_iter()
            .find(|d| d.is_dir())
            .unwrap_or_else(|| data_dir.join("homekit"))
    });
    let sealed = fnp_store::sealed::SealedPaths {
        homekit_dir,
        auth_file: state_dir.join("auth.json"),
    };
    let log_path = [
        data_dir.join("logs/frigate-notify.log"),
        state_dir.join("logs/frigate-notify.log"),
        PathBuf::from("log/app.log"),
    ]
    .into_iter()
    .find(|p| p.is_file())
    .unwrap_or_else(|| data_dir.join("logs/frigate-notify.log"));
    Ok(SystemPaths {
        backup,
        sealed,
        data_dir,
        state_dir,
        log_path,
    })
}

fn backup_error_response(e: fnp_store::backup::BackupError) -> Response {
    use fnp_store::backup::BackupError;
    let status = match e {
        BackupError::NotFound(_) => StatusCode::NOT_FOUND,
        BackupError::Redacted | BackupError::Invalid(_) => StatusCode::UNPROCESSABLE_ENTITY,
        BackupError::Io(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    error_response(status, "backup_failed", &e.to_string())
}

/// Automatic snapshot after a config save / switch change (Go:
/// config save immediate, switches debounced + rate-limited).
/// Fire-and-forget thread; failure is logged to stderr, never
/// fails the change that triggered it.
pub fn auto_backup(state: &AppState, trigger: &'static str) {
    if trigger == "switches" {
        static LAST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(at) = *last {
            if at.elapsed() < std::time::Duration::from_secs(600) {
                return;
            }
        }
        *last = Some(std::time::Instant::now());
    }
    let Ok(paths) = system_paths(state) else {
        return;
    };
    std::thread::spawn(move || {
        if let Err(e) = paths.backup.create(trigger, fnp_core::VERSION) {
            eprintln!("automatic backup ({trigger}) failed: {e}");
        }
    });
}

// ----------------------------------------------------------------
// Backups
// ----------------------------------------------------------------

pub async fn list_backups(State(state): State<AppState>) -> Response {
    let paths = match system_paths(&state) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    match paths.backup.list() {
        Ok(infos) => Json(json!({
            // `size_bytes`/`includes_secrets` are the E-lane UI
            // contract names; includes_secrets=false means no
            // homekit/auth/actions_secret (config.yml channel
            // credentials are inside — see warning).
            "backups": infos
                .iter()
                .map(|info| {
                    let mut row =
                        serde_json::to_value(info).unwrap_or_else(|_| json!({}));
                    if let Some(obj) = row.as_object_mut() {
                        obj.insert("size_bytes".into(), json!(info.size));
                        obj.insert("includes_secrets".into(), json!(false));
                    }
                    row
                })
                .collect::<Vec<_>>(),
            "retention": fnp_store::backup::RETENTION,
            "includes": fnp_store::backup::included_files(),
            "excludes": fnp_store::backup::excluded_files(),
            "warning": "备份包含 config.yml 中的渠道凭据明文，请像配置文件本身一样保管；默认备份不含 HomeKit 配对、控制台密码哈希与 actions_secret。",
        }))
        .into_response(),
        Err(e) => backup_error_response(e),
    }
}

pub async fn create_backup(State(state): State<AppState>) -> Response {
    let paths = match system_paths(&state) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    match paths.backup.create("manual", fnp_core::VERSION) {
        Ok(info) => {
            state.services.record_system(
                "api",
                &format!("backup created: {}", info.name),
                vec!["system.backups".to_string()],
            );
            Json(json!({"status": "ok", "backup": info})).into_response()
        }
        Err(e) => backup_error_response(e),
    }
}

#[derive(Deserialize)]
pub struct DownloadQuery {
    name: Option<String>,
    redacted: Option<String>,
}

pub async fn download_backup(
    State(state): State<AppState>,
    Query(query): Query<DownloadQuery>,
) -> Response {
    let paths = match system_paths(&state) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let name = query.name.unwrap_or_default();
    let data = match paths.backup.read(&name) {
        Ok(d) => d,
        Err(e) => return backup_error_response(e),
    };
    let (data, filename) = if query.redacted.as_deref() == Some("1") {
        // Redact the archive's own config.yml, not the live one.
        let redacted_config = match paths.backup.validate(&data) {
            Ok((_, contents)) => match contents.get("config.yml") {
                Some(raw) => {
                    match fnp_config::redact::redact_config_yaml(&String::from_utf8_lossy(raw)) {
                        Ok((yaml, _)) => Some(yaml.into_bytes()),
                        Err(e) => {
                            return error_response(
                                StatusCode::UNPROCESSABLE_ENTITY,
                                "redact_failed",
                                &format!("redacted export failed: {e}"),
                            );
                        }
                    }
                }
                None => None,
            },
            Err(e) => return backup_error_response(e),
        };
        match paths.backup.redact(&data, redacted_config) {
            Ok(bytes) => (
                bytes,
                format!("{}-redacted.zip", name.trim_end_matches(".zip")),
            ),
            Err(e) => return backup_error_response(e),
        }
    } else {
        (data, name)
    };
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/zip".to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{filename}\""),
            ),
            (header::CACHE_CONTROL, "no-store".to_string()),
        ],
        data,
    )
        .into_response()
}

pub async fn delete_backup(State(state): State<AppState>, Path(name): Path<String>) -> Response {
    let paths = match system_paths(&state) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    match paths.backup.delete(&name) {
        Ok(()) => Json(json!({"status": "ok"})).into_response(),
        Err(e) => backup_error_response(e),
    }
}

/// Validate the config/switches/mute payloads inside an archive
/// before anything on disk changes (Go restoreArchive parity).
/// Returns blocker messages; empty means acceptable.
fn archive_content_blockers(contents: &std::collections::BTreeMap<String, Vec<u8>>) -> Vec<String> {
    let mut blockers = Vec::new();
    if let Some(raw) = contents.get("config.yml") {
        match fnp_config::ConfigDoc::load_str(&String::from_utf8_lossy(raw), &[]) {
            Ok(doc) => {
                for error in doc.validate().errors {
                    blockers.push(format!("backup config.yml is invalid: {error}"));
                }
            }
            Err(e) => blockers.push(format!("backup config.yml does not parse: {e}")),
        }
    }
    if let Some(raw) = contents.get("switches.json") {
        if let Err(e) = fnp_store::SwitchesDoc::load_str(&String::from_utf8_lossy(raw)) {
            blockers.push(format!("backup switches.json is invalid: {e}"));
        }
    }
    for name in ["mute.json", "stats.json"] {
        if let Some(raw) = contents.get(name) {
            if serde_json::from_slice::<JsonValue>(raw).is_err() {
                blockers.push(format!("backup {name} is not valid JSON"));
            }
        }
    }
    blockers
}

fn restore_archive(state: &AppState, paths: &SystemPaths, data: &[u8]) -> Response {
    let (manifest, contents) = match paths.backup.validate(data) {
        Ok(pair) => pair,
        Err(e) => return backup_error_response(e),
    };
    if manifest.redacted {
        return backup_error_response(fnp_store::backup::BackupError::Redacted);
    }
    let blockers = archive_content_blockers(&contents);
    if !blockers.is_empty() {
        return error_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "restore_failed",
            &blockers.join("; "),
        );
    }
    let (manifest, pre_restore) = match paths.backup.restore(data, fnp_core::VERSION) {
        Ok(pair) => pair,
        Err(e) => return backup_error_response(e),
    };
    // Reload in-memory config/switches from the restored files.
    // A reload failure is reported as failure (with the
    // pre-restore snapshot name), never dressed as success.
    let mut reloaded = json!({"config": false, "switches": false});
    let mut reload_errors = Vec::new();
    if contents.contains_key("config.yml") {
        match fnp_config::ConfigDoc::load_file(&paths.backup.config_file) {
            Ok(doc) => {
                *lock(&state.config) = doc;
                reloaded["config"] = json!(true);
            }
            Err(e) => reload_errors.push(format!("config reload failed: {e}")),
        }
    }
    if contents.contains_key("switches.json") {
        match fnp_store::SwitchesDoc::load_file(&paths.state_dir.join("switches.json")) {
            Ok(doc) => {
                *lock(&state.switches) = doc;
                reloaded["switches"] = json!(true);
            }
            Err(e) => reload_errors.push(format!("switches reload failed: {e}")),
        }
    }
    state.services.record_system(
        "api",
        &format!(
            "backup restored ({} files, trigger {})",
            manifest.files.len(),
            manifest.trigger
        ),
        vec!["system.backups".to_string()],
    );
    state.services.config_changed();
    state.services.switches_changed();
    state.services.state_restored(false);
    let files: Vec<String> = manifest.files.iter().map(|f| f.path.clone()).collect();
    if !reload_errors.is_empty() {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({
                "status": "error",
                "code": "restore_reload_failed",
                "message": reload_errors.join("; "),
                "files": files,
                "pre_restore_backup": pre_restore,
                "reloaded": reloaded,
            })),
        )
            .into_response();
    }
    Json(json!({
        "status": "ok",
        "files": files,
        "pre_restore_backup": pre_restore,
        "reloaded": reloaded,
        "warnings": [
            "actions_secret 不在备份内：本机恢复按钮继续有效，跨机恢复后旧按钮失效",
            "mute 已由运行时重载；stats/templates 已落盘（无内存副本，下次使用时读取）；HomeKit 配对不在备份内，桥已按恢复后的开关表全量对账（c# 仅结构变化时递增）",
        ],
    }))
    .into_response()
}

pub async fn restore_backup(State(state): State<AppState>, Path(name): Path<String>) -> Response {
    let paths = match system_paths(&state) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    match paths.backup.read(&name) {
        Ok(data) => restore_archive(&state, &paths, &data),
        Err(e) => backup_error_response(e),
    }
}

pub async fn import_backup(State(state): State<AppState>, body: axum::body::Bytes) -> Response {
    if body.is_empty() {
        return error_response(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "no backup file received (send the zip as the raw request body)",
        );
    }
    let paths = match system_paths(&state) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    restore_archive(&state, &paths, &body)
}

/// `GET /api/v1/backup/{name}` (E-lane alias of
/// `GET /api/v1/backups/download?name=`).
pub async fn download_backup_named(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> Response {
    download_backup(
        State(state),
        Query(DownloadQuery {
            name: Some(name),
            redacted: None,
        }),
    )
    .await
}

/// Extract the `file` part from a multipart/form-data body
/// (browser upload). Minimal parser: one boundary, part headers
/// end at CRLFCRLF, content ends at CRLF + boundary. Returns
/// None when no file part is present.
fn multipart_file_part(content_type: &str, body: &[u8]) -> Option<Vec<u8>> {
    let boundary = content_type
        .split(';')
        .find_map(|part| part.trim().strip_prefix("boundary="))?
        .trim_matches('"')
        .to_string();
    if boundary.is_empty() {
        return None;
    }
    let delimiter = format!("--{boundary}").into_bytes();
    let mut search_from = 0usize;
    loop {
        let pos = body[search_from..]
            .windows(delimiter.len())
            .position(|w| w == delimiter.as_slice())
            .map(|p| p + search_from)?;
        let after = pos + delimiter.len();
        // End of the whole body: `--boundary--`.
        if body[after..].starts_with(b"--") {
            return None;
        }
        let part_start = if body[after..].starts_with(b"\r\n") {
            after + 2
        } else if body[after..].starts_with(b"\n") {
            after + 1
        } else {
            search_from = after;
            continue;
        };
        let header_end = body[part_start..]
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .map(|p| p + part_start)?;
        let headers = String::from_utf8_lossy(&body[part_start..header_end]).to_lowercase();
        let content_start = header_end + 4;
        // Content runs to CRLF + delimiter.
        let mut end_marker = vec![b'\r', b'\n'];
        end_marker.extend_from_slice(&delimiter);
        let content_end = body[content_start..]
            .windows(end_marker.len())
            .position(|w| w == end_marker.as_slice())
            .map(|p| p + content_start)?;
        if headers.contains("name=\"file\"") || headers.contains("filename=") {
            return Some(body[content_start..content_end].to_vec());
        }
        search_from = content_end + 2;
    }
}

/// `POST /api/v1/backup/restore` (E-lane alias): JSON `{name}`
/// restores a stored backup, multipart `file=` uploads one, and
/// a raw zip body imports directly (same as
/// `POST /api/v1/backups/import`).
pub async fn restore_backup_alias(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    if content_type.starts_with("multipart/form-data") {
        let Some(file) = multipart_file_part(&content_type, &body) else {
            return error_response(
                StatusCode::BAD_REQUEST,
                "bad_request",
                "multipart upload has no file part",
            );
        };
        if file.is_empty() {
            return error_response(
                StatusCode::BAD_REQUEST,
                "bad_request",
                "uploaded backup file is empty",
            );
        }
        let paths = match system_paths(&state) {
            Ok(p) => p,
            Err(resp) => return resp,
        };
        return restore_archive(&state, &paths, &file);
    }
    if content_type.contains("application/json") {
        let name = serde_json::from_slice::<JsonValue>(&body)
            .ok()
            .and_then(|v| v.get("name").and_then(|n| n.as_str()).map(str::to_string))
            .unwrap_or_default();
        if name.is_empty() {
            return error_response(
                StatusCode::BAD_REQUEST,
                "bad_request",
                "restore needs {name} or an uploaded backup file",
            );
        }
        return restore_backup(State(state), Path(name)).await;
    }
    import_backup(State(state), body).await
}

fn rehearse_enriched(
    state: &AppState,
    paths: &SystemPaths,
    data: &[u8],
) -> fnp_store::backup::RehearseReport {
    let mut report = paths.backup.rehearse(data, fnp_core::VERSION);
    if let Ok((manifest, contents)) = paths.backup.validate(data) {
        if let Some(raw) = contents.get("config.yml") {
            let text = String::from_utf8_lossy(raw);
            match fnp_config::ConfigDoc::load_str(&text, &[]) {
                Ok(doc) => {
                    let errors = doc.validate().errors;
                    report.config.valid = errors.is_empty();
                    if !errors.is_empty() {
                        report.blockers.push(fnp_store::backup::Note {
                            code: "config_invalid".to_string(),
                            detail: errors.join("; "),
                        });
                    }
                    report.config.errors = errors;
                }
                Err(e) => {
                    report.config.valid = false;
                    report.config.errors = vec![e.to_string()];
                    report.blockers.push(fnp_store::backup::Note {
                        code: "config_parse".to_string(),
                        detail: e.to_string(),
                    });
                }
            }
            let current_source = lock(&state.config).source.clone();
            report.config.sections_changed =
                fnp_config::redact::sections_changed(&current_source, &text);
            if !manifest.redacted {
                if let Ok(fields) = fnp_config::redact::secret_fields_of_yaml(&text) {
                    if !fields.is_empty() {
                        report.secrets.state = "present".to_string();
                        report.secrets.fields = fields;
                        report.warnings.push(fnp_store::backup::Note {
                            code: "secrets_present".to_string(),
                            detail: String::new(),
                        });
                    }
                }
            }
        }
        for blocker in archive_content_blockers(&contents) {
            if !blocker.starts_with("backup config.yml") {
                report.blockers.push(fnp_store::backup::Note {
                    code: "content_invalid".to_string(),
                    detail: blocker,
                });
            }
        }
    }
    report.restorable = report.blockers.is_empty();
    report
}

pub async fn rehearse_backup(State(state): State<AppState>, Path(name): Path<String>) -> Response {
    let paths = match system_paths(&state) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    match paths.backup.read(&name) {
        Ok(data) => Json(json!({
            "status": "ok",
            "report": rehearse_enriched(&state, &paths, &data),
        }))
        .into_response(),
        Err(e) => backup_error_response(e),
    }
}

pub async fn rehearse_upload(State(state): State<AppState>, body: axum::body::Bytes) -> Response {
    if body.is_empty() {
        return error_response(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "no backup file received (send the zip as the raw request body)",
        );
    }
    let paths = match system_paths(&state) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    Json(json!({
        "status": "ok",
        "report": rehearse_enriched(&state, &paths, &body),
    }))
    .into_response()
}

// ----------------------------------------------------------------
// Sealed export / import
// ----------------------------------------------------------------

pub async fn sealed_info(State(state): State<AppState>) -> Response {
    let paths = match system_paths(&state) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    Json(json!({
        "homekit_present": paths.sealed.homekit_present(),
        "auth_present": paths.sealed.auth_present(),
        "includes": ["homekit/ (配对身份与私钥)", "auth.json (可选，控制台密码哈希)"],
        "excludes": ["actions_secret（永不导出，旧动作按钮失效）", "config.yml（走默认备份）"],
        "algorithm": "Argon2id (m=64MiB, t=3, p=1) + XChaCha20-Poly1305",
        "min_passphrase_chars": fnp_store::sealed::MIN_PASSPHRASE_CHARS,
        "warning": "加密导出包含 HomeKit 配对私钥：拿到文件和口令的人可以冒充桥接器。口令是唯一保护，丢失无法恢复；请用长口令并离线保管，不要与默认备份混装或同处存放。",
    }))
    .into_response()
}

#[derive(Deserialize)]
pub struct SealedExportBody {
    /// `password` is the E-lane UI contract name for the same
    /// passphrase (POST /api/v1/backup/export-encrypted).
    #[serde(alias = "password")]
    passphrase: String,
    #[serde(default)]
    include_auth: bool,
}

pub async fn sealed_export(
    State(state): State<AppState>,
    Json(body): Json<SealedExportBody>,
) -> Response {
    let paths = match system_paths(&state) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    // Argon2id is deliberately slow; keep it off the async workers.
    let sealed_paths = paths.sealed.clone();
    let passphrase = body.passphrase;
    let include_auth = body.include_auth;
    let result = tokio::task::spawn_blocking(move || {
        sealed_paths.export(&passphrase, include_auth, fnp_core::VERSION)
    })
    .await;
    match result {
        Ok(Ok((bytes, info))) => {
            state.services.record_system(
                "api",
                &format!(
                    "sealed export created ({} files, auth={})",
                    info.files.len(),
                    info.includes_auth
                ),
                vec!["system.sealed_export".to_string()],
            );
            let stamp = fnp_store::now_rfc3339().replace([':', '-'], "");
            (
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, "application/octet-stream".to_string()),
                    (
                        header::CONTENT_DISPOSITION,
                        format!("attachment; filename=\"frigate-notify-sealed-{stamp}.fnpseal\""),
                    ),
                    (header::CACHE_CONTROL, "no-store".to_string()),
                    (
                        header::HeaderName::from_static("x-fnp-sealed-file-count"),
                        info.files.len().to_string(),
                    ),
                ],
                bytes,
            )
                .into_response()
        }
        Ok(Err(e)) => sealed_error_response(e),
        Err(e) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "sealed_failed",
            &format!("sealed export task failed: {e}"),
        ),
    }
}

pub async fn sealed_import(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let Some(passphrase) = headers
        .get("x-fnp-passphrase")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
    else {
        return error_response(
            StatusCode::BAD_REQUEST,
            "passphrase_required",
            "send the passphrase in the X-FNP-Passphrase header and the sealed file as the raw body",
        );
    };
    if body.is_empty() {
        return error_response(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "no sealed file received",
        );
    }
    let paths = match system_paths(&state) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    // Stop the HomeKit bridge BEFORE swapping its directory
    // (review P1-4): a still-serving old bridge could write
    // pairings/version into the imported store between the swap
    // and the restart. If it cannot stop, abort the import.
    if let Err(e) = state.services.homekit_stop_for_import().await {
        return error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "homekit_stop_failed",
            &format!("sealed import aborted: {}", e.message),
        );
    }
    let sealed_paths = paths.sealed.clone();
    let data = body.to_vec();
    let result = tokio::task::spawn_blocking(move || sealed_paths.import(&passphrase, &data)).await;
    match result {
        Ok(Ok(info)) => {
            // Reload auth so the imported password takes effect and
            // old sessions die with the old store.
            let mut auth_reloaded = false;
            if info.auth_imported {
                match fnp_store::AuthStore::load_file(&paths.sealed.auth_file) {
                    Ok(store) => {
                        *lock(&state.auth) = store;
                        auth_reloaded = true;
                    }
                    Err(e) => {
                        // Bridge was stopped for the swap; bring
                        // it back onto the imported identity even
                        // though auth reload needs a restart.
                        state.services.state_restored(true);
                        return error_response(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "sealed_import_reload_failed",
                            &format!("auth.json imported but reload failed: {e}; restart to apply"),
                        );
                    }
                }
            }
            state.services.record_system(
                "api",
                &format!(
                    "sealed export imported ({} files, auth={})",
                    info.files.len(),
                    info.auth_imported
                ),
                vec!["system.sealed_export".to_string()],
            );
            state.services.state_restored(true);
            Json(json!({
                "status": "ok",
                "files": info.files,
                "auth_imported": info.auth_imported,
                "auth_reloaded": auth_reloaded,
                "preserved_previous_homekit": info.preserved_previous_homekit,
                "warnings": info.warnings,
            }))
            .into_response()
        }
        Ok(Err(e)) => {
            // Import failed: restart the bridge onto the
            // unchanged store it was stopped from.
            state.services.state_restored(true);
            sealed_error_response(e)
        }
        Err(e) => {
            state.services.state_restored(true);
            error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "sealed_failed",
                &format!("sealed import task failed: {e}"),
            )
        }
    }
}

fn sealed_error_response(e: fnp_store::sealed::SealedError) -> Response {
    use fnp_store::sealed::SealedError;
    let (status, code) = match e {
        SealedError::WrongPassphraseOrCorrupt => (
            StatusCode::UNPROCESSABLE_ENTITY,
            "wrong_passphrase_or_corrupt",
        ),
        SealedError::Invalid(_) => (StatusCode::UNPROCESSABLE_ENTITY, "sealed_invalid"),
        SealedError::Io(_) => (StatusCode::INTERNAL_SERVER_ERROR, "sealed_failed"),
    };
    error_response(status, code, &e.to_string())
}

// ----------------------------------------------------------------
// Diagnostics
// ----------------------------------------------------------------

struct DiagGather {
    status: JsonValue,
    secrets: Vec<String>,
    redacted_config: Option<String>,
    secret_fields: Vec<String>,
    log_path: String,
    log_exists: bool,
    log_size: u64,
    log_lines: Vec<String>,
    backup_summary: Vec<String>,
}

async fn gather_diag(state: &AppState, paths: &SystemPaths) -> DiagGather {
    let status = state
        .services
        .status()
        .await
        .unwrap_or_else(|e| json!({"status": "unavailable", "error": e.message}));
    let (secrets, redacted_config, secret_fields) = {
        let config = lock(&state.config);
        let secrets = fnp_config::redact::secret_values(&config.effective);
        let (yaml, fields) = match fnp_config::redact::redact_config_yaml(&config.source) {
            Ok(pair) => (Some(pair.0), pair.1),
            Err(_) => (None, Vec::new()),
        };
        (secrets, yaml, fields)
    };
    let log_meta = std::fs::metadata(&paths.log_path).ok();
    let log_lines = diag::recent_log_lines(&paths.log_path, diag::DIAG_LOG_LINES, &secrets);
    let backup_summary = paths
        .backup
        .list()
        .map(|infos| {
            infos
                .iter()
                .take(5)
                .map(|i| format!("{} {} {} {}B", i.name, i.created_at, i.trigger, i.size))
                .collect()
        })
        .unwrap_or_default();
    DiagGather {
        status,
        secrets,
        redacted_config,
        secret_fields,
        log_path: paths.log_path.display().to_string(),
        log_exists: log_meta.is_some(),
        log_size: log_meta.map(|m| m.len()).unwrap_or(0),
        log_lines,
        backup_summary,
    }
}

pub async fn diagnostics(State(state): State<AppState>) -> Response {
    let paths = match system_paths(&state) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let gather = gather_diag(&state, &paths).await;
    fn scrub(v: &JsonValue, secrets: &[String]) -> JsonValue {
        match v {
            JsonValue::String(s) => JsonValue::String(diag::redact_log_line(s, secrets)),
            JsonValue::Array(items) => {
                JsonValue::Array(items.iter().map(|i| scrub(i, secrets)).collect())
            }
            JsonValue::Object(map) => JsonValue::Object(
                map.iter()
                    .map(|(k, val)| (k.clone(), scrub(val, secrets)))
                    .collect(),
            ),
            other => other.clone(),
        }
    }
    Json(json!({
        "version": fnp_core::VERSION,
        "health": gather.status.get("status").cloned().unwrap_or(JsonValue::Null),
        "data_dir": paths.data_dir.display().to_string(),
        "log_path": gather.log_path,
        "log_exists": gather.log_exists,
        "log_size": gather.log_size,
        "log_lines": gather.log_lines,
        "connection": scrub(&gather.status.get("connection").cloned().unwrap_or(JsonValue::Null), &gather.secrets),
        "channels": diag::channel_status_lines(&gather.status, &gather.secrets),
        "frigate_profile": gather.status.get("frigate_profile").cloned().unwrap_or(JsonValue::Null),
        "secret_fields": gather.secret_fields,
        "backups": gather.backup_summary,
    }))
    .into_response()
}

pub async fn diagnostics_download(State(state): State<AppState>) -> Response {
    let paths = match system_paths(&state) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let gather = gather_diag(&state, &paths).await;
    let bundle = diag::diagnostic_bundle(&diag::BundleInput {
        generated_at: fnp_store::now_rfc3339(),
        version: fnp_core::VERSION,
        status: &gather.status,
        secrets: &gather.secrets,
        redacted_config_yaml: gather.redacted_config,
        secret_fields: gather.secret_fields,
        log_path: gather.log_path,
        log_lines: gather.log_lines,
        backup_summary: gather.backup_summary,
    });
    (
        StatusCode::OK,
        [
            (
                header::CONTENT_TYPE,
                "text/plain; charset=utf-8".to_string(),
            ),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"frigate-notify-diagnostics.txt\"".to_string(),
            ),
            (header::CACHE_CONTROL, "no-store".to_string()),
        ],
        bundle,
    )
        .into_response()
}

// ----------------------------------------------------------------
// Frigate profile two-way
// ----------------------------------------------------------------

fn frigate_client(
    state: &AppState,
) -> (fnp_config::TypedConfig, Option<fnp_frigate::FrigateClient>) {
    let (typed, password, headers) = {
        let config = lock(&state.config);
        let typed = config.typed();
        let password = config
            .effective
            .get("frigate")
            .and_then(|f| f.get("password"))
            .and_then(|p| p.as_str())
            .unwrap_or_default()
            .to_string();
        let headers = typed.frigate.headers.clone();
        (typed, password, headers)
    };
    if typed.frigate.server.is_empty() {
        return (typed, None);
    }
    let client = fnp_frigate::FrigateClient::new(fnp_frigate::FrigateConfig {
        server: typed.frigate.server.clone(),
        username: typed.frigate.username.clone(),
        password,
        ignoressl: typed.frigate.ignoressl,
        headers,
        timeout: std::time::Duration::from_secs(5),
    })
    .ok();
    (typed, client)
}

pub async fn frigate_profiles(State(state): State<AppState>) -> Response {
    let (typed, client) = frigate_client(&state);
    let enabled = typed.advanced.profiles_enabled;
    // Active from the retained profile/state topic, via status.
    let status = state.services.status().await.unwrap_or_else(|_| json!({}));
    let mut active = status
        .get("frigate_profile")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let mut known = !active.is_empty();
    let mut available: Vec<String> = Vec::new();
    let mut source = "manual";
    let mut minor: Option<u32> = None;
    let mut probe_error: Option<String> = None;
    if !enabled {
        source = "disabled";
    } else if let Some(client) = client {
        let (version_result, profiles_result) = tokio::join!(client.version(), client.profiles());
        match version_result {
            Ok(version) => minor = fnp_frigate::profile::frigate_minor_version(&version),
            Err(e) => probe_error = Some(e.message),
        }
        if fnp_frigate::profile::profile_unsupported(minor) {
            source = "unsupported";
        } else {
            match profiles_result {
                Ok((names, api_active)) => {
                    available = names;
                    source = "api";
                    if !known && !api_active.is_empty() {
                        active = api_active;
                        known = true;
                    }
                }
                Err(e) => {
                    // Degrade to manual entry, explicitly (Go).
                    probe_error = Some(e.message);
                    source = "manual";
                }
            }
        }
    }
    Json(json!({
        "enabled": enabled,
        "active": active,
        "known": known,
        "available": available,
        "source": source,
        "frigate_minor_version": minor.unwrap_or(0),
        "classification_states": state.services.classification_states().await
            .unwrap_or_else(|_| json!([])),
        "probe_error": probe_error,
        "note": "切换 profile 会清除 Frigate 的运行时开关覆盖；以 profile/state 回显为准。",
    }))
    .into_response()
}

#[derive(Deserialize)]
pub struct ProfileSetBody {
    name: String,
}

pub async fn frigate_profile_set(
    State(state): State<AppState>,
    Json(body): Json<ProfileSetBody>,
) -> Response {
    let name = body.name.trim().to_string();
    if !fnp_frigate::profile::valid_profile_name(&name) {
        return error_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_profile_name",
            "invalid profile name",
        );
    }
    let (typed, client) = frigate_client(&state);
    if !typed.advanced.profiles_enabled {
        return error_response(
            StatusCode::CONFLICT,
            "profile_disabled",
            "Frigate profiles are disabled (alerts.profiles.enabled=false)",
        );
    }
    if !typed.frigate.mqtt_enabled {
        return error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "profile_mqtt_disabled",
            "Frigate MQTT is disabled; profile switching publishes over MQTT",
        );
    }
    // Known-old Frigate refuses; unknown version proceeds (Go).
    if let Some(client) = client {
        if let Ok(version) = client.version().await {
            let minor = fnp_frigate::profile::frigate_minor_version(&version);
            if fnp_frigate::profile::profile_unsupported(minor) {
                return error_response(
                    StatusCode::CONFLICT,
                    "profile_unsupported",
                    "Frigate profiles require Frigate 0.18 or newer",
                );
            }
        }
    }
    // Preferred: the runtime's existing broker connection.
    let via = match state.services.frigate_profile_set(name.clone()).await {
        Ok(_) => "runtime_mqtt",
        Err(e) if e.code == "profile_publish_not_wired" => {
            // Fallback until the runtime wires the hook: one-shot
            // connection with a distinct client id, PubAck-waited.
            let mqtt_password = {
                let config = lock(&state.config);
                config
                    .effective
                    .get("frigate")
                    .and_then(|f| f.get("mqtt"))
                    .and_then(|m| m.get("password"))
                    .and_then(|p| p.as_str())
                    .unwrap_or_default()
                    .to_string()
            };
            let cfg = fnp_frigate::MqttConfig {
                host: typed.frigate.mqtt_server.clone(),
                port: typed.frigate.mqtt_port,
                client_id: typed.frigate.mqtt_clientid.clone(),
                username: typed.frigate.mqtt_username.clone(),
                password: mqtt_password,
                topic_prefix: typed.frigate.mqtt_topic_prefix.clone(),
                controls_enabled: false,
                ..Default::default()
            };
            if cfg.host.is_empty() {
                return error_response(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "profile_mqtt_unconfigured",
                    "Frigate MQTT server is not configured",
                );
            }
            match fnp_frigate::profile::publish_profile_oneshot(
                &cfg,
                &name,
                std::time::Duration::from_secs(10),
            )
            .await
            {
                Ok(()) => "oneshot_mqtt",
                Err(failure) => {
                    return error_response(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "profile_publish_failed",
                        &failure.message,
                    );
                }
            }
        }
        Err(e) => {
            let status = StatusCode::from_u16(e.status).unwrap_or(StatusCode::SERVICE_UNAVAILABLE);
            return error_response(status, &e.code, &e.message);
        }
    };
    state.services.record_system(
        "api",
        &format!("frigate profile set: {name} (via {via})"),
        vec!["frigate.profile".to_string()],
    );
    Json(json!({
        "status": "ok",
        "name": name,
        "via": via,
        "note": "已发布到 profile/set；以 profile/state 回显确认生效，切换会清除 Frigate 运行时开关覆盖。",
    }))
    .into_response()
}

// ----------------------------------------------------------------
// Update banner backend
// ----------------------------------------------------------------

#[derive(Deserialize)]
pub struct VersionCheckQuery {
    force: Option<String>,
}

pub async fn version_check(
    State(state): State<AppState>,
    Query(query): Query<VersionCheckQuery>,
) -> Response {
    let enabled = {
        let config = lock(&state.config);
        config.typed().general.update_check_enabled.unwrap_or(true)
    };
    let current = fnp_core::VERSION;
    if !enabled {
        return Json(json!({
            "current": current,
            "enabled": false,
            "latest": "",
            "update_available": false,
            "release_url": "",
            "checked_at": JsonValue::Null,
            "check_error": "",
            "error": "",
            "self_update": false,
        }))
        .into_response();
    }
    let force = matches!(query.force.as_deref(), Some("1") | Some("true"));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    // Hold the cache lock across the fetch (Go parity): checks are
    // rare and this keeps concurrent console loads from
    // stampeding the feed.
    let mut cache = state.update_cache.lock().await;
    if cache.due(now, force) {
        let url = fnp_frigate::update::releases_url();
        match fnp_frigate::update::fetch_latest_release(&url, current).await {
            Ok((tag, html_url)) => cache.record_success(now, tag, html_url),
            Err(e) => cache.record_failure(now, e),
        }
    }
    Json(json!({
        "current": current,
        "enabled": true,
        "latest": cache.latest,
        "update_available": cache.update_available(current),
        "release_url": cache.release_url,
        "checked_at": cache.checked_at_unix.map(fnp_store::rfc3339_of_unix),
        "check_error": cache.last_error,
        // E-lane UI contract name for the same failure note.
        "error": cache.last_error,
        "self_update": false,
    }))
    .into_response()
}
