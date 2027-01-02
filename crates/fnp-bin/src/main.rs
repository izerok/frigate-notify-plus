//! Thin entry point: parse flags, init logging, call fnp-runtime.

use std::path::PathBuf;

fn print_help() {
    println!(
        "frigate-notify-plus {} (Rust rewrite)\n\n\
         Usage: frigate-notify-plus [--data-dir DIR] [--config FILE] [--port PORT]\n\n\
         Data dir: --data-dir / FN_DATA_DIR (default: current directory).\n\
         Config:   --config / FN_CONFIGFILE (default: <data-dir>/config.yml).\n\
         Port:     --port / FN_APP__API__PORT / app.api.port (default 8000).\n\
         switches.json and auth.json live next to the config file;\n\
         homekit/ holds the HomeKit pairing identity (bridge on :51826\n\
         when alerts.controls.homekit_enabled is on; mDNS needs host networking).",
        fnp_runtime_version()
    );
}

fn fnp_runtime_version() -> &'static str {
    // Version single source is the workspace package version.
    concat!("v", env!("CARGO_PKG_VERSION"))
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    let mut options = fnp_runtime::RuntimeOptions::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                print_help();
                return;
            }
            "--data-dir" | "-d" => match args.next() {
                Some(v) => options.data_dir = Some(PathBuf::from(v)),
                None => {
                    eprintln!("--data-dir requires a value");
                    std::process::exit(2);
                }
            },
            "--config" | "-c" => match args.next() {
                Some(v) => options.config_file = Some(PathBuf::from(v)),
                None => {
                    eprintln!("--config requires a value");
                    std::process::exit(2);
                }
            },
            "--port" => match args.next() {
                Some(v) => match v.parse::<u16>() {
                    Ok(port) => options.port = Some(port),
                    Err(_) => {
                        eprintln!("invalid --port value: {v} (expected 0-65535)");
                        std::process::exit(2);
                    }
                },
                None => {
                    eprintln!("--port requires a value");
                    std::process::exit(2);
                }
            },
            other => {
                eprintln!("unknown argument: {other} (try --help)");
                std::process::exit(2);
            }
        }
    }
    if let Err(e) = fnp_runtime::serve(options).await {
        eprintln!("fatal: {e}");
        std::process::exit(1);
    }
}
