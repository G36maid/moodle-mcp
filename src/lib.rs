//! moodle-mcp library crate — re-exported by the binary in `src/main.rs`.
//!
//! - [`client::MoodleClient`] — Moodle Web Services REST client
//! - [`config::Config`] — configuration (env vars + credential file)
//! - [`credentials`] — the stored credential (`moodle-mcp auth`)
//! - [`session`] — one-shot per-invocation Moodle context (shared helpers)
//! - [`cli`] — the clap CLI frontend (tool subcommands)
//! - [`auth`] — the `auth` login/status/logout actions
//! - [`error::MoodleError`] — typed Moodle API errors
//! - [`tools::MoodleMcp`] — the rmcp MCP server surface
//! - [`util`] — shaping helpers

pub mod auth;
pub mod cli;
pub mod client;
pub mod config;
pub mod credentials;
pub mod error;
pub mod logging;
pub mod output;
pub mod session;
pub mod sso;
pub mod tools;
pub mod util;
