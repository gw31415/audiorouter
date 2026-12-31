mod app_capture;
mod audio;
mod cli;
mod composite;
mod daemon;
mod dashboard;
mod denoise;
#[cfg(target_os = "macos")]
mod direct_monitor;
mod distribution;
#[cfg(target_os = "macos")]
mod headphones;
#[cfg(target_os = "macos")]
mod inline_loader;
mod log_buffer;
mod meter;
mod mixer;
mod provider;
mod service;
#[cfg(target_os = "macos")]
mod status_item;
mod tui;
mod virtual_devices;
pub use audiorouter_core::{RuntimeSnapshot, RuntimeState, config, devices, error, validate};
use serde_json::{Value, json};

fn main() -> std::process::ExitCode {
    use tracing_subscriber::fmt::writer::MakeWriterExt;
    use tracing_subscriber::{filter::Targets, prelude::*};
    // Only target and level directives are used by the router. Keep regular
    // expression parsing out of the audio service and short-lived CLI.
    let filter = std::env::var("RUST_LOG")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .and_then(|s| s.parse::<Targets>().ok())
        .unwrap_or_else(|| Targets::new().with_default(tracing::Level::WARN));
    tracing_subscriber::registry()
        .with(filter)
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(std::io::stderr.and(log_buffer::Writer::default)),
        )
        .init();
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args == ["daemon"] {
        let result = daemon::start();
        return match result {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("{e:#}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    let json_mode = args.iter().any(|a| a == "--json" || a == "--ndjson");
    let raw = args.iter().any(|s| s == "--source");
    let result = cli::run(args).unwrap_or_else(|e| {
        let code = match e.downcast_ref::<std::io::Error>().map(|e| e.kind()) {
            Some(std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) => "timeout",
            Some(std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound) => {
                "unavailable"
            }
            Some(std::io::ErrorKind::PermissionDenied) => "permission_denied",
            _ => "invalid_request",
        };
        json!({"api_version":1,"ok":false,"error":{"code":code,"message":format!("{e:#}")}})
    });
    if result.is_null() {
        return std::process::ExitCode::SUCCESS;
    }
    let ok = result["ok"] == true;
    let output = if json_mode {
        result.to_string()
    } else if raw && ok {
        result["data"]["source"].as_str().unwrap_or("").to_string()
    } else if ok {
        serde_json::to_string_pretty(&result["data"]).unwrap()
    } else {
        result["error"]["message"]
            .as_str()
            .unwrap_or("failed")
            .to_owned()
    };
    use std::io::Write;
    if ok || json_mode {
        let _ = writeln!(std::io::stdout(), "{output}");
    } else {
        eprintln!("{output}");
    }
    std::process::ExitCode::from(if ok {
        0
    } else {
        match result["error"]["code"].as_str().unwrap_or("") {
            "invalid_request" => 2,
            "unavailable" => 3,
            "conflict" | "stale_form" | "resync_required" => 4,
            "permission_denied" => 5,
            "unsupported" => 6,
            "timeout" => 7,
            _ => 8,
        }
    })
}

fn success(data: Value) -> Value {
    json!({"api_version":1,"ok":true,"data":data})
}
