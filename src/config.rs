/// Runtime configuration, loaded from environment variables.
#[derive(Debug, Clone)]
pub struct Config {
    /// Base URL of the Moodle site, e.g. `https://moodle.example.com`.
    pub base_url: String,
    /// Moodle web service token (`wstoken`).
    pub token: String,
    /// Request timeout in seconds; also caps the startup timezone lookup.
    pub timeout_secs: u64,
    /// IANA name from MOODLE_TIMEZONE; typos fail at load. `None` = ask Moodle.
    pub timezone: Option<String>,
    /// Hide all write/upload/escape-hatch tools (MOODLE_READ_ONLY=true) —
    /// read-only access for cautious setups.
    pub read_only: bool,
    /// Additional tool names to hide (MOODLE_DISABLE_TOOLS, comma-separated);
    /// unknown names warn at startup instead of failing it.
    pub disabled_tools: Vec<String>,
    /// Optional User-Agent override (MOODLE_UA). Defaults to the honest
    /// `moodle-mcp/{version}`; the override exists for institutional-filtering
    /// edge cases, not as a stealth feature.
    pub user_agent: Option<String>,
    /// Allow the file tools to fetch URLs outside the configured site
    /// (MOODLE_ALLOW_EXTERNAL_FETCH). Default off: the MCP process makes
    /// requests the user's agent harness cannot see or gate, so its network
    /// footprint stays inside the Moodle site.
    pub allow_external_fetch: bool,
    /// Expose the raw escape hatch pair `list_ws_functions` +
    /// `call_ws_function` (MOODLE_ENABLE_WS_FUNCTION). Default off: the raw
    /// web-service surface — including writes — must be a conscious opt-in,
    /// and a discovery tool whose calls cannot be executed is a dead end.
    /// MOODLE_READ_ONLY hides `call_ws_function` regardless.
    pub enable_ws_function: bool,
}

/// Parse a boolean env switch: accepts true/false spellings (1/0, yes/no,
/// on/off) case-insensitively; anything else is a startup error. Silent
/// fallback would turn a typo'd safety switch (MOODLE_READ_ONLY=ture) into
/// its default — the one mistake the operator cannot see.
fn parse_bool_flag(name: &str, raw: &str) -> Result<bool, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Ok(true),
        "0" | "false" | "no" | "off" => Ok(false),
        _ => Err(format!(
            "{name}: '{}' is not a boolean value — use true or false (1/0, yes/no, on/off also work)",
            raw.trim()
        )),
    }
}

/// Normalize a site URL and enforce the https policy: schemeless input
/// defaults to https; plain http is rejected unless the host is loopback
/// (local test instances) or `allow_http` is set (intranet-only
/// deployments). Used by both `serve` (MOODLE_URL) and `auth` (--url / prompt)
/// so the two entry points cannot drift apart.
pub fn normalize_site_url(raw: &str, allow_http: bool) -> Result<String, String> {
    let trimmed = raw.trim();
    let with_scheme = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.trim_end_matches('/').to_string()
    } else {
        format!("https://{}", trimmed.trim_end_matches('/'))
    };
    let url =
        url::Url::parse(&with_scheme).map_err(|e| format!("invalid site URL '{trimmed}': {e}"))?;
    let host = url.host_str().unwrap_or_default();
    if url.scheme() == "http" && !crate::util::is_loopback_host(host) && !allow_http {
        return Err(format!(
            "refusing plain http for '{trimmed}' — the token (and on `auth`, the password) \
             would travel unencrypted; use https:// (local test instance? use \
             http://localhost, or set MOODLE_ALLOW_HTTP=1 / --allow-http)"
        ));
    }
    Ok(with_scheme)
}

/// Decide where the (url, token) pair comes from. Pure so the precedence
/// table is unit-testable without touching the process environment (env
/// mutation is unsafe in edition 2024 and races parallel tests).
fn resolve_source(
    env_url: Option<String>,
    env_token: Option<String>,
    credential_file: Option<&std::path::Path>,
) -> Result<(String, String), String> {
    match (env_url, env_token) {
        (Some(u), Some(t)) => Ok((u, t)),
        (None, None) => {
            let path = match credential_file {
                Some(p) => p.to_path_buf(),
                None => crate::credentials::credentials_path()?,
            };
            match crate::credentials::load_from(&path)? {
                Some(c) => Ok((c.url, c.token)),
                None => Err(format!(
                    "no credentials found — run `moodle-mcp auth` once to store them in {}, \
                     or set both MOODLE_URL and MOODLE_TOKEN",
                    path.display()
                )),
            }
        }
        // A token is site-bound: mixing one source's URL with the other's
        // token would only surface later as a baffling invalidtoken error —
        // refuse the half-configured state at startup instead.
        (Some(_), None) => Err(
            "MOODLE_URL is set but MOODLE_TOKEN is not — set both, or unset both to use the \
             credential stored by `moodle-mcp auth`"
                .into(),
        ),
        (None, Some(_)) => Err(
            "MOODLE_TOKEN is set but MOODLE_URL is not — set both, or unset both to use the \
             credential stored by `moodle-mcp auth`"
                .into(),
        ),
    }
}

/// Parse MOODLE_TIMEOUT_SECS: a typo must fail startup, not silently
/// become the default — the same rule the boolean switches follow.
fn parse_timeout_secs(raw: &str) -> Result<u64, String> {
    let secs: u64 = raw.trim().parse().map_err(|_| {
        format!(
            "MOODLE_TIMEOUT_SECS: '{}' is not a number of seconds (e.g. 60)",
            raw.trim()
        )
    })?;
    if secs == 0 {
        return Err("MOODLE_TIMEOUT_SECS: must be at least 1 second".to_string());
    }
    Ok(secs)
}

impl Config {
    /// Resolution order (the `gh` / `GH_TOKEN` model): both env vars set →
    /// env wins entirely; neither → the credential file `moodle-mcp auth`
    /// wrote; exactly one set → error (a token is site-bound — mixing a
    /// file token with an env URL would produce a confusing invalidtoken);
    /// no file either → plain-language error pointing at `moodle-mcp auth`.
    pub fn load() -> Result<Self, String> {
        Self::load_from_file(None)
    }

    /// [`Config::load`] with an explicit credential-file path (tests); `None`
    /// uses the platform default.
    pub fn load_from_file(credential_file: Option<&std::path::Path>) -> Result<Self, String> {
        let env_url = std::env::var("MOODLE_URL")
            .ok()
            .filter(|v| !v.trim().is_empty());
        let env_token = std::env::var("MOODLE_TOKEN")
            .ok()
            .filter(|v| !v.trim().is_empty());
        let (raw_url, token) = resolve_source(env_url, env_token, credential_file)?;
        Self::from_parts(&raw_url, token)
    }

    /// Environment-only construction (the pre-credential-file behaviour):
    /// both vars are required.
    pub fn from_env() -> Result<Self, String> {
        let raw_url = std::env::var("MOODLE_URL")
            .map_err(|_| "MOODLE_URL is required (e.g. https://moodle.example.com)".to_string())?;
        let token = std::env::var("MOODLE_TOKEN")
            .map_err(|_| "MOODLE_TOKEN is required (Moodle web service token)".to_string())?;
        Self::from_parts(&raw_url, token)
    }

    /// Shared validation pipeline for a (url, token) pair from any source.
    fn from_parts(raw_url: &str, token: String) -> Result<Self, String> {
        // Plain http is rejected here (not just warned about): the token — and
        // on `auth`, the password — would otherwise travel in cleartext.
        // Loopback hosts are exempt so local Docker test instances work
        // without flags; MOODLE_ALLOW_HTTP covers intranet-only http sites.
        let allow_http = match std::env::var("MOODLE_ALLOW_HTTP") {
            Ok(v) => parse_bool_flag("MOODLE_ALLOW_HTTP", &v)?,
            Err(_) => false,
        };
        let base_url = normalize_site_url(raw_url, allow_http)
            .map_err(|e| format!("invalid site URL: {e}"))?;
        let timeout_secs = match std::env::var("MOODLE_TIMEOUT_SECS") {
            Ok(v) => parse_timeout_secs(&v)?,
            Err(_) => 60,
        };
        let timezone = std::env::var("MOODLE_TIMEZONE")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        if let Some(tz) = &timezone
            && crate::util::parse_timezone(tz).is_err()
        {
            return Err(format!(
                "MOODLE_TIMEZONE: '{}' is not an IANA timezone name (e.g. Asia/Taipei)",
                tz
            ));
        }
        let read_only = match std::env::var("MOODLE_READ_ONLY") {
            Ok(v) => parse_bool_flag("MOODLE_READ_ONLY", &v)?,
            Err(_) => false,
        };
        let disabled_tools = std::env::var("MOODLE_DISABLE_TOOLS")
            .ok()
            .map(|v| {
                v.split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let user_agent = std::env::var("MOODLE_UA")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        let allow_external_fetch = match std::env::var("MOODLE_ALLOW_EXTERNAL_FETCH") {
            Ok(v) => parse_bool_flag("MOODLE_ALLOW_EXTERNAL_FETCH", &v)?,
            Err(_) => false,
        };
        let enable_ws_function = match std::env::var("MOODLE_ENABLE_WS_FUNCTION") {
            Ok(v) => parse_bool_flag("MOODLE_ENABLE_WS_FUNCTION", &v)?,
            Err(_) => false,
        };
        Ok(Self {
            base_url,
            token,
            timeout_secs,
            timezone,
            read_only,
            disabled_tools,
            user_agent,
            allow_external_fetch,
            enable_ws_function,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tmp_credential_file(name: &str, body: Option<serde_json::Value>) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("moodle-mcp-cfg-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        let path = dir.join("credentials.json");
        if let Some(body) = body {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(&path, body.to_string()).unwrap();
        }
        path
    }

    #[test]
    fn env_pair_wins_over_the_credential_file() {
        let path = tmp_credential_file(
            "envwins",
            Some(
                json!({"url": "https://file.example.com", "token": "filetok",
                        "service": "moodle_mobile_app", "obtained_at": "2026-01-01T00:00:00Z"}),
            ),
        );
        let (url, token) = resolve_source(
            Some("https://env.example.com".into()),
            Some("envtok".into()),
            Some(&path),
        )
        .unwrap();
        assert_eq!(
            (url.as_str(), token.as_str()),
            ("https://env.example.com", "envtok")
        );
        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    #[test]
    fn no_env_falls_back_to_the_credential_file() {
        let path = tmp_credential_file(
            "filefallback",
            Some(
                json!({"url": "https://moodle.example.com", "token": "filetok",
                        "service": "moodle_mobile_app", "obtained_at": "2026-01-01T00:00:00Z"}),
            ),
        );
        let (url, token) = resolve_source(None, None, Some(&path)).unwrap();
        assert_eq!(
            (url.as_str(), token.as_str()),
            ("https://moodle.example.com", "filetok")
        );
        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    #[test]
    fn half_set_env_is_refused_with_a_fix() {
        let path = tmp_credential_file("halfset", None);
        for (u, t) in [
            (Some("https://x.example.com".to_string()), None),
            (None, Some("tok".to_string())),
        ] {
            let err = resolve_source(u, t, Some(&path)).unwrap_err();
            assert!(err.contains("set both"), "must suggest the fix: {err}");
            assert!(err.contains("moodle-mcp auth"), "must point at auth: {err}");
        }
    }

    #[test]
    fn nothing_anywhere_names_the_fix() {
        let path = tmp_credential_file("nothing", None);
        let err = resolve_source(None, None, Some(&path)).unwrap_err();
        assert!(
            err.contains("no credentials found"),
            "must say what's wrong: {err}"
        );
        assert!(err.contains("moodle-mcp auth"), "must point at auth: {err}");
        assert!(err.contains(path.display().to_string().as_str()));
    }

    #[test]
    fn corrupt_credential_file_fails_visibly() {
        let path = tmp_credential_file("corrupt", Some(json!("not an object")));
        let err = resolve_source(None, None, Some(&path)).unwrap_err();
        assert!(
            err.contains("not valid"),
            "must explain the file is broken: {err}"
        );
        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    #[test]
    fn schemeless_defaults_to_https() {
        assert_eq!(
            normalize_site_url("moodle3.ntnu.edu.tw", false).unwrap(),
            "https://moodle3.ntnu.edu.tw"
        );
        assert_eq!(
            normalize_site_url("moodle3.ntnu.edu.tw/", false).unwrap(),
            "https://moodle3.ntnu.edu.tw"
        );
    }

    #[test]
    fn bool_flags_accept_true_and_false_spellings() {
        for yes in ["1", "true", "YES", "On", "  true  "] {
            assert!(parse_bool_flag("X", yes).unwrap(), "{yes} must parse true");
        }
        for no in ["0", "false", "NO", "Off", " 0 "] {
            assert!(!parse_bool_flag("X", no).unwrap(), "{no} must parse false");
        }
        for bad in ["", "ture", "2", "enabled"] {
            assert!(parse_bool_flag("X", bad).is_err(), "{bad} must be rejected");
        }
    }

    #[test]
    fn https_passes_through() {
        assert_eq!(
            normalize_site_url("https://moodle.example.com", false).unwrap(),
            "https://moodle.example.com"
        );
    }

    #[test]
    fn plain_http_rejected_unless_loopback_or_opt_in() {
        assert!(normalize_site_url("http://moodle.example.com", false).is_err());
        assert_eq!(
            normalize_site_url("http://moodle.example.com", true).unwrap(),
            "http://moodle.example.com"
        );
        assert_eq!(
            normalize_site_url("http://localhost:8080", false).unwrap(),
            "http://localhost:8080"
        );
        assert_eq!(
            normalize_site_url("http://127.0.0.1:8000", false).unwrap(),
            "http://127.0.0.1:8000"
        );
    }

    #[test]
    fn garbage_is_rejected() {
        assert!(normalize_site_url("not a url", false).is_err());
    }

    #[test]
    fn timeout_typo_fails_instead_of_defaulting() {
        // safety-relevant env values must fail loudly — same rule as the
        // boolean switches
        for bad in ["6O", "", "abc", "0", "-5"] {
            assert!(parse_timeout_secs(bad).is_err(), "{bad} must be rejected");
        }
        assert_eq!(parse_timeout_secs("90").unwrap(), 90);
        assert_eq!(parse_timeout_secs(" 60 ").unwrap(), 60);
    }

    #[test]
    fn loopback_detection_matches_host_shapes() {
        for host in [
            "localhost",
            "moodle.localhost",
            "127.0.0.1",
            "127.8.9.10",
            "::1",
        ] {
            assert!(crate::util::is_loopback_host(host), "{host} is loopback");
        }
        for host in ["example.com", "localhost.evil.com", "10.0.0.1"] {
            assert!(!crate::util::is_loopback_host(host), "{host} is not");
        }
    }
}
