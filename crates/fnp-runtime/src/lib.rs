//! Assembly: resolve the data directory, load config/switches/auth,
//! decide `default_mode`, serve the API and run the engine
//! (MQTT ingest, judgement, 12 channels, scheduled summaries,
//! ledger, and the M4 HomeKit bridge when
//! `alerts.controls.homekit_enabled` is on).

pub mod actions;
pub mod delivery;
pub mod engine;
pub mod homekit;
pub mod shadow;
pub use delivery::QueueApiError;
pub use engine::Engine;

use std::path::PathBuf;

#[derive(Debug, Clone, Default)]
pub struct RuntimeOptions {
    pub data_dir: Option<PathBuf>,
    pub config_file: Option<PathBuf>,
    pub port: Option<u16>,
    /// HomeKit HAP port override (tests); production is 51826.
    pub homekit_port: Option<u16>,
    /// HomeKit mDNS override (tests/sandboxes); production on.
    pub homekit_mdns: Option<bool>,
}

pub struct Loaded {
    pub state: fnp_api::AppState,
    pub engine: std::sync::Arc<Engine>,
    pub port: u16,
    pub config_path: PathBuf,
    pub legacy_data_detected: bool,
    pub legacy_reasons: Vec<String>,
    pub api_enabled: bool,
}

/// Detect v0.27 migration data for `default_mode` (SPEC §1.2).
/// Presence checks only: `homekit/` is stat'ed for existence in the
/// two places it can live (DataDir and config directory); the
/// bridge itself opens it later, and only when HomeKit is
/// enabled (SPEC §4.4). An empty
/// or untouched sample config alone does not make an install
/// "legacy"; any other data file does.
pub fn detect_legacy(
    data_dir: &std::path::Path,
    config_path: &std::path::Path,
    config_dir: &std::path::Path,
) -> Vec<String> {
    let mut reasons = Vec::new();
    let mut check = |path: PathBuf, label: &str| {
        if path.exists() && !reasons.iter().any(|r: &String| r == label) {
            reasons.push(label.to_string());
        }
    };
    for dir in [data_dir, config_dir] {
        check(dir.join("homekit"), "homekit/");
        check(dir.join("switches.json"), "switches.json");
        check(dir.join("auth.json"), "auth.json");
        check(dir.join("history.jsonl"), "history.jsonl");
        check(dir.join("mute.json"), "mute.json");
        check(dir.join("ack.json"), "ack.json");
        check(dir.join("feedback.jsonl"), "feedback.jsonl");
        check(dir.join("telegram_state.json"), "telegram_state.json");
        check(dir.join("delivery_queue.json"), "delivery_queue.json");
        check(dir.join("matrix.db"), "matrix.db");
        check(dir.join("backups"), "backups/");
        check(dir.join("templates"), "templates/");
    }
    if let Ok(text) = std::fs::read_to_string(config_path) {
        let meaningful = text
            .lines()
            .any(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'));
        let sample = text.contains("SAMPLE CONFIG FILE");
        if meaningful && !sample {
            reasons.push("config.yml".to_string());
        }
    }
    reasons
}

pub fn load(options: &RuntimeOptions) -> Result<Loaded, String> {
    let data_dir = options
        .data_dir
        .clone()
        .or_else(|| std::env::var_os("FN_DATA_DIR").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."));
    let config_path = options
        .config_file
        .clone()
        .or_else(|| std::env::var_os("FN_CONFIGFILE").map(PathBuf::from))
        .unwrap_or_else(|| data_dir.join("config.yml"));
    let config_dir = config_path
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."));
    let switches_path = config_dir.join("switches.json");
    let auth_path = config_dir.join("auth.json");
    let legacy_reasons = detect_legacy(&data_dir, &config_path, &config_dir);
    let legacy = !legacy_reasons.is_empty();

    let config = fnp_config::ConfigDoc::load_file(&config_path)
        .map_err(|e| format!("loading {}: {e}", config_path.display()))?;
    let validation = config.validate();
    for e in &validation.errors {
        tracing::error!(error = %e, "config validation error (serving anyway; fix via patch API)");
    }
    for w in &validation.warnings {
        tracing::warn!(warning = %w, "config validation warning");
    }
    let report = config.migration_report();
    if !report.unknown_keys.is_empty() {
        tracing::info!(unknown = ?report.unknown_keys, "unknown config keys preserved");
    }
    for hit in &report.cut_face_hits {
        tracing::warn!(code = %hit.code, detail = %hit.detail, "migration cut-face hit");
    }
    for w in &config.env_warnings {
        tracing::warn!(warning = %w, "env override ignored");
    }
    for w in &config.yaml_warnings {
        tracing::warn!(warning = %w, "YAML fidelity warning");
    }
    if !config.merge_keys_expanded.is_empty() {
        tracing::info!(
            paths = ?config.merge_keys_expanded,
            "YAML merge keys expanded at load"
        );
    }
    let typed = config.typed();
    let port = match options.port {
        Some(p) if p != 0 => p,
        Some(_) => return Err("--port must be 1-65535".to_string()),
        None => {
            // A config port that validation rejects (0, >65535,
            // wrong type) must not silently bind a clamped/random
            // port and log a misleading address.
            if validation
                .errors
                .iter()
                .any(|e| e.starts_with("app.api.port"))
            {
                return Err(
                    "app.api.port is invalid (must be an integer 1-65535); fix config.yml or pass --port"
                        .to_string(),
                );
            }
            typed.api_port
        }
    };
    let switches = fnp_store::SwitchesDoc::load_file(&switches_path)
        .map_err(|e| format!("loading {}: {e}", switches_path.display()))?;
    // Fail closed: a corrupt auth.json stops startup (see AuthError).
    let auth = fnp_store::AuthStore::load_file(&auth_path)
        .map_err(|e| format!("loading {}: {e}", auth_path.display()))?;
    if !auth.enabled() {
        tracing::warn!("no console password set: anyone on the LAN can open the console");
    }
    let default_mode = if legacy { "advanced" } else { "simple" };
    tracing::info!(
        version = fnp_core::VERSION,
        config = %config_path.display(),
        legacy_data = legacy,
        legacy_reasons = ?legacy_reasons,
        default_mode,
        "loaded data directory"
    );
    // Resolve the pairing directory exactly once: wherever it
    // already lives wins (data dir, else config dir in Go
    // layouts), defaulting to the data dir. The bridge and the
    // sealed export/import share this resolution.
    let homekit_dir = [data_dir.join("homekit"), config_dir.join("homekit")]
        .into_iter()
        .find(|d| d.is_dir())
        .unwrap_or_else(|| data_dir.join("homekit"));
    let state = fnp_api::AppState::new(config, switches, auth, default_mode);
    let engine = Engine::new(
        state.config.clone(),
        state.switches.clone(),
        data_dir.clone(),
        default_mode,
    )?;
    engine.configure_homekit(
        homekit_dir.clone(),
        options.homekit_port.unwrap_or(fnp_homekit::HAP_PORT),
        options.homekit_mdns.unwrap_or(true),
    );
    let state = state
        .with_services(engine.clone() as std::sync::Arc<dyn fnp_api::Services>)
        .with_data_dir(data_dir.clone())
        .with_homekit_dir(homekit_dir);
    Ok(Loaded {
        state,
        engine,
        port,
        config_path,
        legacy_data_detected: legacy,
        legacy_reasons,
        api_enabled: typed.api_enabled,
    })
}

pub async fn serve(options: RuntimeOptions) -> Result<(), String> {
    // Single crypto provider (ring) for reqwest/lettre/rumqttc;
    // reqwest is built rustls-no-provider, so install the process
    // default before any TLS client is constructed.
    #[allow(deprecated)] // ring chosen deliberately; see fnp-channels http.rs
    let _ = rustls::crypto::ring::default_provider().install_default();
    let loaded = load(&options)?;
    // Engine runs regardless of the API toggle: MQTT ingest,
    // judgement, channels and summaries are the product core.
    loaded.engine.start();
    if !loaded.api_enabled {
        tracing::warn!(
            "app.api.enabled=false: API not started; engine (MQTT/channels/summaries/HomeKit) running"
        );
        shutdown_signal().await;
        loaded.engine.shutdown_homekit().await;
        return Ok(());
    }
    // Dual-stack first ([::] accepts IPv4-mapped on Linux), IPv4
    // fallback where IPv6 is unavailable.
    let (listener, addr) =
        match tokio::net::TcpListener::bind(format!("[::]:{}", loaded.port)).await {
            Ok(l) => (l, format!("[::]:{}", loaded.port)),
            Err(v6_err) => {
                let addr = format!("0.0.0.0:{}", loaded.port);
                let l = tokio::net::TcpListener::bind(&addr).await.map_err(|e| {
                    format!("binding {addr} (after IPv6 bind failed: {v6_err}): {e}")
                })?;
                (l, addr)
            }
        };
    tracing::info!(addr = %addr, version = fnp_core::VERSION, "API listening (MQTT/channels/summaries/ledger/HomeKit live)");
    let result = axum_serve(listener, fnp_api::router(loaded.state)).await;
    loaded.engine.shutdown_homekit().await;
    result
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut sigterm =
            match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                Ok(s) => s,
                Err(_) => {
                    let _ = tokio::signal::ctrl_c().await;
                    return;
                }
            };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = sigterm.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
    tracing::info!("shutdown requested");
}

// Small indirection so fnp-runtime does not need its own axum dep pin
// beyond what fnp-api re-exports through its router type.
async fn axum_serve(listener: tokio::net::TcpListener, router: axum::Router) -> Result<(), String> {
    axum::serve(
        listener,
        router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("fnp-runtime-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn legacy_detection_homekit_only_and_empty_config() {
        // homekit-only data dir is legacy (advanced), contents untouched.
        let dir = temp_dir("hk");
        std::fs::create_dir_all(dir.join("homekit")).unwrap();
        std::fs::write(dir.join("homekit/identity.json"), "{}").unwrap();
        let reasons = detect_legacy(&dir, &dir.join("config.yml"), &dir);
        assert!(reasons.contains(&"homekit/".to_string()), "{reasons:?}");
        assert_eq!(
            std::fs::read_to_string(dir.join("homekit/identity.json")).unwrap(),
            "{}"
        );
        std::fs::remove_dir_all(&dir).ok();

        // Empty / comment-only / sample config alone is not legacy.
        let dir = temp_dir("empty");
        std::fs::write(dir.join("config.yml"), "# only a comment\n").unwrap();
        assert!(detect_legacy(&dir, &dir.join("config.yml"), &dir).is_empty());
        std::fs::write(
            dir.join("config.yml"),
            "## SAMPLE CONFIG FILE\napp:\n  mode:\n",
        )
        .unwrap();
        assert!(detect_legacy(&dir, &dir.join("config.yml"), &dir).is_empty());
        // A real config is legacy; so is history alone.
        std::fs::write(
            dir.join("config.yml"),
            "frigate:\n  server: http://f:5000\n",
        )
        .unwrap();
        assert!(
            detect_legacy(&dir, &dir.join("config.yml"), &dir).contains(&"config.yml".to_string())
        );
        std::fs::remove_file(dir.join("config.yml")).unwrap();
        std::fs::write(dir.join("history.jsonl"), "{}\n").unwrap();
        assert!(
            detect_legacy(&dir, &dir.join("config.yml"), &dir)
                .contains(&"history.jsonl".to_string())
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn load_honours_api_enabled_and_rejects_bad_port() {
        let dir = temp_dir("api");
        std::fs::write(
            dir.join("config.yml"),
            "app:\n  api:\n    enabled: false\n    port: 8123\n",
        )
        .unwrap();
        let loaded = load(&RuntimeOptions {
            data_dir: Some(dir.clone()),
            ..Default::default()
        })
        .unwrap();
        assert!(!loaded.api_enabled);
        assert_eq!(loaded.port, 8123);

        std::fs::write(dir.join("config.yml"), "app:\n  api:\n    port: 99999\n").unwrap();
        let err = load(&RuntimeOptions {
            data_dir: Some(dir.clone()),
            ..Default::default()
        })
        .err()
        .expect("bad port must refuse load");
        assert!(err.contains("app.api.port"), "{err}");

        // Corrupt auth.json refuses load (fail closed).
        std::fs::write(dir.join("config.yml"), "app:\n  api:\n    port: 8123\n").unwrap();
        std::fs::write(dir.join("auth.json"), "{corrupt").unwrap();
        let err = load(&RuntimeOptions {
            data_dir: Some(dir.clone()),
            ..Default::default()
        })
        .err()
        .expect("corrupt auth must refuse load");
        assert!(err.contains("auth.json"), "{err}");
        std::fs::remove_dir_all(&dir).ok();
    }
}
