//! Assembly: resolve the data directory, load config/switches/auth,
//! decide `default_mode`, serve the API. R1 starts no MQTT, no channel
//! senders and no HomeKit — and says so in capabilities instead of
//! faking connected state.

use std::path::PathBuf;

#[derive(Debug, Clone, Default)]
pub struct RuntimeOptions {
    pub data_dir: Option<PathBuf>,
    pub config_file: Option<PathBuf>,
    pub port: Option<u16>,
}

pub struct Loaded {
    pub state: fnp_api::AppState,
    pub port: u16,
    pub config_path: PathBuf,
    pub legacy_data_detected: bool,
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
    // NOTE: homekit/ next to these files is deliberately never opened
    // in M1 (zero-touch, SPEC §4.4). Its mere presence still counts as
    // legacy data for default_mode, via the switches/config check.
    let legacy = config_path.exists() || switches_path.exists() || auth_path.exists();

    let config = fnp_config::ConfigDoc::load_file(&config_path)
        .map_err(|e| format!("loading {}: {e}", config_path.display()))?;
    let validation = config.validate();
    for e in &validation.errors {
        tracing::error!(error = %e, "config validation error (serving anyway in R1; fix via patch API)");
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
    let port = options.port.unwrap_or_else(|| config.typed().api_port);
    let switches = fnp_store::SwitchesDoc::load_file(&switches_path)
        .map_err(|e| format!("loading {}: {e}", switches_path.display()))?;
    let auth = fnp_store::AuthStore::load_file(&auth_path);
    if !auth.enabled() {
        tracing::warn!("no console password set: anyone on the LAN can open the console");
    }
    let default_mode = if legacy { "advanced" } else { "simple" };
    tracing::info!(
        version = fnp_core::VERSION,
        config = %config_path.display(),
        legacy_data = legacy,
        default_mode,
        "loaded data directory"
    );
    Ok(Loaded {
        state: fnp_api::AppState::new(config, switches, auth, default_mode),
        port,
        config_path,
        legacy_data_detected: legacy,
    })
}

pub async fn serve(options: RuntimeOptions) -> Result<(), String> {
    let loaded = load(&options)?;
    let addr = format!("0.0.0.0:{}", loaded.port);
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .map_err(|e| format!("binding {addr}: {e}"))?;
    tracing::info!(addr = %addr, version = fnp_core::VERSION, "API listening (R1: no MQTT/channels/HomeKit yet)");
    axum_serve(listener, fnp_api::router(loaded.state)).await
}

// Small indirection so fnp-runtime does not need its own axum dep pin
// beyond what fnp-api re-exports through its router type.
async fn axum_serve(listener: tokio::net::TcpListener, router: axum::Router) -> Result<(), String> {
    axum::serve(listener, router)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
            tracing::info!("shutdown requested");
        })
        .await
        .map_err(|e| e.to_string())
}
