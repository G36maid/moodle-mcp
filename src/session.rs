//! One-shot per-invocation Moodle context, shared by the CLI frontend (and
//! any future non-MCP frontend) with the MCP tool wrappers: one
//! `core_webservice_get_site_info` call answers identity, release and the
//! allowed-function list. The MCP surface keeps its TTL-cached wrappers in
//! [`crate::tools::MoodleMcp`] built on the same pure extraction functions,
//! so the two frontends cannot drift apart.

use serde_json::Value;

use crate::client::MoodleClient;
use crate::error::MoodleError;

/// Everything derivable from a single site-info call.
pub struct SessionContext {
    info: Value,
}

impl SessionContext {
    pub async fn load(client: &MoodleClient) -> Result<Self, MoodleError> {
        Ok(Self {
            info: client
                .call("core_webservice_get_site_info", &serde_json::json!({}))
                .await?,
        })
    }

    /// The token owner's user id.
    pub fn user_id(&self) -> i64 {
        self.info.get("userid").and_then(Value::as_i64).unwrap_or(0)
    }

    /// Major release number (e.g. 4 for "4.5+ (Build: 20241007)"), if the
    /// site reports a parseable release.
    pub fn release_major(&self) -> Option<u32> {
        self.info
            .get("release")
            .and_then(Value::as_str)
            .and_then(crate::util::release_major)
    }

    /// Canonical site host (`siteurl`) for the file tools' same-site guard —
    /// alias-configured sites serve files from wwwroot.
    pub fn siteurl(&self) -> Option<&str> {
        self.info.get("siteurl").and_then(Value::as_str)
    }

    /// The raw site-info payload (identity, release, functions — shape is
    /// Moodle's own; `whoami_shape` is the distilled form).
    pub fn raw(&self) -> &Value {
        &self.info
    }

    /// The WS functions enabled for this token.
    pub fn allowed_functions(&self) -> Vec<String> {
        function_names(&self.info)
    }

    /// Resolve the WS function name for version-dependent features (see
    /// [`pick_from_allowed`]).
    pub fn pick_function(&self, candidates: &[&str]) -> Result<String, MoodleError> {
        pick_from_allowed(&self.allowed_functions(), candidates)
    }
}

/// The token owner's enrolled course ids (one-shot; the MCP wrapper caches
/// this per session).
pub async fn enrolled_course_ids(
    client: &MoodleClient,
    user_id: i64,
) -> Result<Vec<i64>, MoodleError> {
    let raw: Value = client
        .call(
            "core_enrol_get_users_courses",
            &serde_json::json!({ "userid": user_id }),
        )
        .await?;
    Ok(raw
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|c| c.get("id").and_then(Value::as_i64))
        .collect())
}

/// Extract the enabled-function names from a site-info payload. Entries are
/// objects `{name, version}` on every Moodle version; plain strings are
/// tolerated.
pub fn function_names(site_info: &Value) -> Vec<String> {
    site_info
        .get("functions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|f| {
            if let Some(s) = f.as_str() {
                Some(s.to_string())
            } else {
                f.get("name").and_then(Value::as_str).map(str::to_string)
            }
        })
        .collect()
}

/// Pick the first candidate function enabled for this token; when the list
/// is unavailable, optimistically use the first candidate (the call itself
/// will fail with a precise error if the function is not enabled).
pub fn pick_from_allowed(allowed: &[String], candidates: &[&str]) -> Result<String, MoodleError> {
    if allowed.is_empty() {
        return Ok(candidates[0].to_string());
    }
    candidates
        .iter()
        .find(|c| allowed.iter().any(|f| f == *c))
        .map(|c| (*c).to_string())
        .ok_or_else(|| {
            MoodleError::Config(format!(
                "none of the required functions are enabled for this token: {}",
                candidates.join(", ")
            ))
        })
}

/// Pick the zone timestamps render in: MOODLE_TIMEZONE if set (Config has
/// validated it), else what [`crate::tools::site::detect_timezone`] finds,
/// else UTC. The stdio server spawns this so the MCP handshake is not
/// delayed; the CLI awaits it directly.
pub async fn resolve_timezone(client: &MoodleClient, env_tz: Option<&str>, timeout_secs: u64) {
    if let Some(name) = env_tz {
        let tz =
            crate::util::parse_timezone(name).expect("MOODLE_TIMEZONE validated at config load");
        crate::util::set_timezone(tz);
        tracing::info!(%name, "timestamp timezone set from MOODLE_TIMEZONE");
        return;
    }
    let budget = std::time::Duration::from_secs(timeout_secs);
    match crate::tools::site::detect_timezone(client, budget).await {
        Some((tz, source)) => {
            crate::util::set_timezone(tz);
            tracing::info!(timezone = %tz, source, "timestamp timezone detected from Moodle");
        }
        None => tracing::info!(
            "could not detect the Moodle timezone — rendering timestamps in UTC; \
             set MOODLE_TIMEZONE to override"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn function_names_tolerates_objects_and_strings() {
        let info = json!({
            "userid": 7,
            "functions": [
                { "name": "core_x", "version": "3.7" },
                "core_y"
            ]
        });
        assert_eq!(function_names(&info), vec!["core_x", "core_y"]);
        assert_eq!(function_names(&json!({})), Vec::<String>::new());
    }

    #[test]
    fn pick_prefers_the_first_enabled_candidate() {
        let allowed: Vec<String> = vec!["b".into(), "c".into()];
        assert_eq!(pick_from_allowed(&allowed, &["a", "b", "c"]).unwrap(), "b");
    }

    #[test]
    fn pick_is_optimistic_without_a_list() {
        assert_eq!(pick_from_allowed(&[], &["a", "b"]).unwrap(), "a");
    }

    #[test]
    fn pick_names_all_candidates_when_none_enabled() {
        let err = pick_from_allowed(&["x".to_string()], &["a", "b"]).unwrap_err();
        assert!(err.to_string().contains("a, b"), "{err}");
    }
}
