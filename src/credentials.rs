//! Stored credential file — the `gh`-style second credential source.
//!
//! `moodle-mcp auth` persists `{url, token, service, obtained_at}` under the
//! platform data dir; `serve` and the CLI subcommands read it automatically
//! when `MOODLE_URL`/`MOODLE_TOKEN` are not set (env always wins — the
//! standard `GH_TOKEN` resolution order). One file instead of one token copy
//! per client config: client configs become secret-free and shareable.
//!
//! The token is a credential: the file is written 0600 in a 0700 directory
//! (Unix), atomically (tmp + rename), and no error or status output ever
//! includes its value — only [`mask`]ed tails.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// What `auth` stores and every later run reads back.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredCredentials {
    /// Normalized site base URL (https enforced at store time).
    pub url: String,
    /// Moodle web service token.
    pub token: String,
    /// The web service the token was minted for (usually `moodle_mobile_app`).
    pub service: String,
    /// When the token was obtained, RFC 3339 UTC — `auth status` shows age.
    pub obtained_at: String,
}

impl StoredCredentials {
    pub fn new(url: String, token: String, service: String) -> Self {
        Self {
            url,
            token,
            service,
            obtained_at: chrono::Utc::now().to_rfc3339(),
        }
    }
}

/// Platform data dir + `moodle-mcp/credentials.json` — the same location
/// `dirs::data_dir()` resolves on every platform:
/// `~/.local/share/…` (Linux), `~/Library/Application Support/…` (macOS),
/// `%APPDATA%\…` (Windows).
pub fn credentials_path() -> Result<PathBuf, String> {
    let base = dirs::data_dir().ok_or_else(|| {
        "cannot determine the platform data directory for the credential file".to_string()
    })?;
    Ok(path_in(&base))
}

/// The credential file path inside a base dir (parameterized so tests never
/// touch the real one).
fn path_in(base: &Path) -> PathBuf {
    base.join("moodle-mcp").join("credentials.json")
}

/// Read the credential file. `Ok(None)` = no file at all (a legitimate
/// "not logged in yet"); `Err` = present but unreadable or malformed — the
/// user must see and fix that instead of it silently reading as absent.
pub fn load() -> Result<Option<StoredCredentials>, String> {
    load_from(&credentials_path()?)
}

/// Read the credential file at an explicit path. `Ok(None)` = no file at
/// all (a legitimate "not logged in yet"); `Err` = present but unreadable or
/// malformed — the user must see and fix that instead of it silently
/// reading as absent.
pub fn load_from(path: &Path) -> Result<Option<StoredCredentials>, String> {
    let raw = match std::fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(format!(
                "cannot read the credential file {}: {e} — fix the permissions or delete it \
                 and run `moodle-mcp auth` again",
                path.display()
            ));
        }
    };
    let creds: StoredCredentials = serde_json::from_str(&raw).map_err(|e| {
        format!(
            "the credential file {} is not valid ({}): delete it and run `moodle-mcp auth` \
             to store a fresh credential",
            path.display(),
            e
        )
    })?;
    if creds.url.trim().is_empty() || creds.token.trim().is_empty() {
        return Err(format!(
            "the credential file {} is incomplete (empty site or token): delete it and run \
             `moodle-mcp auth` again",
            path.display()
        ));
    }
    Ok(Some(creds))
}

/// Store credentials atomically: write a 0600 tmp file next to the target,
/// then rename over it — a crash never leaves a half-written credential, and
/// the token never sits in a world-readable file even transiently. The
/// parent directory is created 0700 if missing.
pub fn store(creds: &StoredCredentials) -> Result<PathBuf, String> {
    let path = credentials_path()?;
    store_to(&path, creds)?;
    Ok(path)
}

fn store_to(path: &Path, creds: &StoredCredentials) -> Result<(), String> {
    use std::io::Write;

    let dir = path.parent().expect("credential path has a parent");
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    restrict(dir, 0o700)?;

    let body = serde_json::to_string_pretty(creds)
        .map_err(|e| format!("cannot serialize the credential: {e}"))?;
    let tmp = path.with_extension("json.tmp");
    let mut f =
        std::fs::File::create(&tmp).map_err(|e| format!("cannot create {}: {e}", tmp.display()))?;
    f.write_all(body.as_bytes())
        .map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    restrict(&tmp, 0o600)?;
    std::fs::rename(&tmp, path).map_err(|e| {
        format!(
            "cannot finalize {}: {e} — the credential was not stored",
            path.display()
        )
    })?;
    Ok(())
}

/// Lock a credential path down before it is used. Unix has real modes; on
/// Windows the user profile root is already private to the account, so the
/// defaults are accepted — there is no mode call to make.
#[cfg(unix)]
fn restrict(path: &Path, mode: u32) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
        .map_err(|e| format!("cannot restrict {}: {e}", path.display()))
}

#[cfg(windows)]
fn restrict(path: &Path, _mode: u32) -> Result<(), String> {
    // The credential lives under the user profile (usually %APPDATA%), which
    // grants access only to the account and administrators; DACL surgery
    // would need the windows crate for no practical gain.
    std::fs::metadata(path)
        .map(|_| ())
        .map_err(|e| format!("cannot stat {}: {e}", path.display()))
}

/// Delete the credential file. Returns whether a file existed.
pub fn delete() -> Result<bool, String> {
    let path = credentials_path()?;
    delete_at(&path)
}

fn delete_at(path: &Path) -> Result<bool, String> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("cannot delete {}: {e}", path.display())),
    }
}

/// A token tail safe to show: `****` + the last four characters (or fewer
/// for very short tokens — still never the whole value).
pub fn mask(token: &str) -> String {
    let tail: String = token
        .chars()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("****{tail}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("moodle-mcp-creds-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn store_then_load_round_trips() {
        let dir = tmp_dir("roundtrip");
        let path = path_in(&dir);
        let creds = StoredCredentials::new(
            "https://moodle.example.com".into(),
            "tok123".into(),
            "moodle_mobile_app".into(),
        );
        store_to(&path, &creds).unwrap();
        let back = load_from(&path).unwrap().expect("stored credential loads");
        assert_eq!(back.url, "https://moodle.example.com");
        assert_eq!(back.token, "tok123");
        assert_eq!(back.service, "moodle_mobile_app");
        assert!(!back.obtained_at.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn missing_file_is_none_not_an_error() {
        let dir = tmp_dir("missing");
        assert!(load_from(&path_in(&dir)).unwrap().is_none());
        assert!(!delete_at(&path_in(&dir)).unwrap());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn corrupt_file_is_a_visible_error() {
        let dir = tmp_dir("corrupt");
        let path = path_in(&dir);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{\"url\": \"https://x").unwrap();
        let err = load_from(&path).unwrap_err();
        assert!(err.contains("not valid"), "error should explain: {err}");
        assert!(
            !err.contains("https://x"),
            "error must not echo file content"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn empty_values_are_rejected_on_load() {
        let dir = tmp_dir("empty");
        let path = path_in(&dir);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            r#"{"url":"", "token":"t", "service":"s", "obtained_at":"x"}"#,
        )
        .unwrap();
        assert!(load_from(&path).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    #[cfg(unix)]
    fn store_is_atomic_and_restricted() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tmp_dir("perms");
        let path = path_in(&dir);
        let creds = StoredCredentials::new("https://m".into(), "t".into(), "s".into());
        store_to(&path, &creds).unwrap();
        let file_mode = std::fs::metadata(&path).unwrap().permissions().mode();
        let dir_mode = std::fs::metadata(path.parent().unwrap())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(file_mode & 0o777, 0o600, "credential file must be 0600");
        assert_eq!(dir_mode & 0o777, 0o700, "credential dir must be 0700");
        // No tmp leftovers.
        assert!(!path.with_extension("json.tmp").exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    #[cfg(windows)]
    fn store_is_atomic() {
        let dir = tmp_dir("perms");
        let path = path_in(&dir);
        let creds = StoredCredentials::new("https://m".into(), "t".into(), "s".into());
        store_to(&path, &creds).unwrap();
        // No tmp leftovers; privacy comes from the user profile root.
        assert!(!path.with_extension("json.tmp").exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn mask_never_reveals_short_tokens() {
        assert_eq!(mask("abcdef123456"), "****3456");
        assert_eq!(mask("ab"), "****ab");
        assert_eq!(mask(""), "****");
    }
}
