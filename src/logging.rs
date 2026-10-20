//! Tracing setup shared by every binary entry point. stdout is the MCP
//! JSON-RPC stream on `serve` and holds the CLI's JSON output on tool
//! subcommands — logs always go to stderr.

use tracing_subscriber::EnvFilter;

pub fn init() {
    // Product level first (closed set): MOODLE_LOG_LEVEL=error|warn|info|
    // debug|trace — trace is the only content-bearing level (response body
    // snippets land in the log — users of shared machines should not enable
    // it). RUST_LOG stays as the advanced escape hatch
    // (EnvFilter per-module syntax); invalid product values warn and fall
    // through to it, then to info.
    let raw_level = std::env::var("MOODLE_LOG_LEVEL")
        .ok()
        .map(|v| v.trim().to_ascii_lowercase())
        .filter(|v| !v.is_empty());
    let filter = match raw_level.as_deref() {
        Some(level @ ("error" | "warn" | "info" | "debug" | "trace")) => EnvFilter::new(level),
        Some(invalid) => {
            eprintln!(
                "moodle-mcp: invalid MOODLE_LOG_LEVEL '{invalid}' (error|warn|info|debug|trace) — falling back to RUST_LOG/info"
            );
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"))
        }
        None => EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
    };
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        // stdout is reserved for the MCP JSON-RPC stream and CLI output —
        // never write there.
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .init();
}
