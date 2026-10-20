//! `moodle-mcp auth` — obtain a web service token without touching curl,
//! then store it in the platform credential file (the `gh` model: auth once,
//! every later invocation — `serve`, CLI subcommands, cron jobs — reads it
//! automatically; env vars still win).
//!
//! - `auth` / `auth login` — interactive by default (site URL, username,
//!   password prompted one at a time, password masked with `*`); every
//!   prompt can be skipped by passing the value as a flag, so scripts work
//!   non-interactively too. On success the credential is stored (dir 0700,
//!   file 0600, atomic write) and the terminal shows a masked tail — never
//!   the token. `--output env` prints a ready-to-source export line instead
//!   (for shells); `--output json` prints the raw response (for piping into
//!   a secret manager; it contains the token by design).
//! - `auth status` — which site/user the credential belongs to, and its age;
//!   never the token.
//! - `auth logout` — delete the stored credential.
//!
//! **credentials** mode: POST `/login/token.php` with username/password.
//! Schools with a maintained SSO driver ([`crate::sso`], matched by host)
//! skip this and replay their own login chain instead — auth picks the
//! path per host, before any request moves.
//!
//! Prompts render on stderr, so `--output json` on stdout stays pipeable.

use inquire::validator::Validation;
use inquire::{Password, PasswordDisplayMode, Text};
use serde_json::Value;

use crate::cli::{AuthAction, LoginArgs, OutputMode};

pub async fn run_action(action: Option<AuthAction>) -> Result<(), Box<dyn std::error::Error>> {
    // Bare `moodle-mcp auth` means login — the common path stays the short
    // one the docs advertise.
    match action.unwrap_or(AuthAction::Login(LoginArgs::default())) {
        AuthAction::Login(args) => login(&args).await,
        AuthAction::Status => status().await,
        AuthAction::Logout => logout(),
    }
}

async fn login(args: &LoginArgs) -> Result<(), Box<dyn std::error::Error>> {
    let base_url_raw = match &args.url {
        Some(u) => u.trim_end_matches('/').to_string(),
        None => prompt_url()?,
    };
    // One policy for both entry points (serve validates MOODLE_URL the same
    // way): schemeless defaults to https; plain http is rejected unless
    // loopback or explicitly allowed — the password is about to cross it.
    let mut base_url = match crate::config::normalize_site_url(&base_url_raw, args.allow_http) {
        Ok(u) => u,
        Err(e) => {
            eprintln!("moodle-mcp auth: {e}");
            return Err("invalid site URL".into());
        }
    };
    // Schools migrate hosts (moodle.example.edu -> moodle3.example.edu) with
    // a bare 303 to the new homepage; every request to the old origin would
    // land on the front page instead of the page asked for.
    if let Some(final_origin) = crate::client::resolve_site_redirect(&base_url).await {
        eprintln!("moodle-mcp auth: note: {base_url} redirects to {final_origin} — using it");
        base_url = final_origin;
    }

    let username = match &args.username {
        Some(u) => u.clone(),
        None => prompt_username()?,
    };
    let password = match &args.password {
        Some(p) => p.clone(),
        None => prompt_password()?,
    };

    let service = args
        .service
        .clone()
        .unwrap_or_else(|| "moodle_mobile_app".to_string());

    // Schools with a maintained driver (src/sso/) log in through their own
    // SSO chain; everyone else through credentials mode — invalidlogin
    // there points at the missing driver (one PR away).
    let token_payload = if crate::sso::supports_sso(&base_url) {
        match crate::sso::sso_login(&base_url, &service, &username, &password).await {
            Ok(outcome) => serde_json::json!({ "token": outcome.token }),
            Err(e) => {
                eprintln!("moodle-mcp auth: {e}");
                return Err("token acquisition failed".into());
            }
        }
    } else {
        match crate::client::MoodleClient::fetch_token(&base_url, &username, &password, &service)
            .await
        {
            Ok(payload) => payload,
            Err(e) => {
                eprintln!("{e}");
                if e.to_string().contains("no local Moodle password") {
                    eprintln!(
                        "moodle-mcp auth: no SSO driver is maintained for this school yet — \
                         ask your admin for a token, or contribute one"
                    );
                }
                return Err("token acquisition failed".into());
            }
        }
    };

    let token = token_payload
        .get("token")
        .and_then(Value::as_str)
        .ok_or("response did not contain a token")?
        .to_string();

    // Store first, then report: whatever output mode follows, the machine
    // state ends up consistent.
    let stored_path = match crate::credentials::store(&crate::credentials::StoredCredentials::new(
        base_url.clone(),
        token.clone(),
        service.clone(),
    )) {
        Ok(path) => path,
        Err(e) => {
            eprintln!("moodle-mcp auth: {e}");
            return Err("could not store the credential".into());
        }
    };

    match args.output.clone().unwrap_or_default() {
        OutputMode::Pretty => {
            println!("Token obtained ({service}).");
            println!(
                "Stored in {} — `serve` and CLI subcommands pick it up automatically.",
                stored_path.display()
            );
            println!("  site  {base_url}",);
            println!("  token {}", crate::credentials::mask(&token));
            println!();
            println!("The token is a credential — treat it like a password.");
        }
        // The line is meant for `source`/`eval` — a token from a hostile
        // server must not be able to break out of the quoting.
        OutputMode::Env => {
            println!(
                "Token obtained ({service}); stored in {}.",
                stored_path.display()
            );
            println!(
                "export MOODLE_URL='{}' MOODLE_TOKEN='{}'",
                shell_single_quoted(&base_url),
                shell_single_quoted(&token)
            );
        }
        // Explicitly opt-in raw payload: this is the script/secret-manager
        // path, and it contains the token by design.
        OutputMode::Json => {
            println!("{token_payload}");
        }
    }
    Ok(())
}

async fn status() -> Result<(), Box<dyn std::error::Error>> {
    let env_url = std::env::var("MOODLE_URL")
        .ok()
        .filter(|v| !v.trim().is_empty());
    let env_token = std::env::var("MOODLE_TOKEN")
        .ok()
        .filter(|v| !v.trim().is_empty());

    let (source, creds) = match (env_url.is_some(), env_token.is_some()) {
        (true, true) => ("environment (MOODLE_URL / MOODLE_TOKEN)".to_string(), None),
        (false, false) => {
            let path = crate::credentials::credentials_path()?;
            match crate::credentials::load()? {
                Some(c) => (format!("file ({})", path.display()), Some(c)),
                None => {
                    eprintln!(
                        "no credential stored in {} and no MOODLE_URL/MOODLE_TOKEN set — \
                         run `moodle-mcp auth` to log in",
                        path.display()
                    );
                    std::process::exit(1);
                }
            }
        }
        // Half-set env cannot resolve to anything coherent — mirror the
        // Config::load error so both entry points say the same thing.
        _ => {
            eprintln!(
                "moodle-mcp auth status: MOODLE_URL/MOODLE_TOKEN must be set together — set \\\n\
                 both, or unset both to use the stored credential"
            );
            std::process::exit(1);
        }
    };

    let cfg =
        crate::config::Config::load().map_err(|e| -> Box<dyn std::error::Error> { e.into() })?;
    println!("Credential source: {source}");
    println!("  site  {}", cfg.base_url);
    if let Some(c) = &creds {
        println!(
            "  token {} ({})",
            crate::credentials::mask(&c.token),
            age(&c.obtained_at)
        );
    } else {
        println!("  token {}", crate::credentials::mask(&cfg.token));
    }

    // Best-effort live verification: the interesting answers are "the site
    // confirms this is user X" and "the site rejects the token" — a network
    // failure is reported as such, not as a bad credential.
    let client = crate::client::MoodleClient::new(cfg)
        .map_err(|e| -> Box<dyn std::error::Error> { e.into() })?;
    match crate::session::SessionContext::load(&client).await {
        Ok(ctx) => {
            let info = ctx.raw();
            let name = info.get("fullname").and_then(Value::as_str).unwrap_or("?");
            let username = info.get("username").and_then(Value::as_str).unwrap_or("?");
            let release = info.get("release").and_then(Value::as_str).unwrap_or("?");
            println!("  user  {name} ({username}) — verified just now against Moodle {release}");
        }
        Err(e) => {
            println!(
                "  user  could not verify against the site: {}",
                crate::error::scrub_token(&e.to_string())
            );
        }
    }
    Ok(())
}

fn logout() -> Result<(), Box<dyn std::error::Error>> {
    match crate::credentials::delete()? {
        true => println!("Stored credential removed."),
        false => println!("No stored credential to remove."),
    }
    if std::env::var("MOODLE_URL").is_ok_and(|v| !v.trim().is_empty())
        || std::env::var("MOODLE_TOKEN").is_ok_and(|v| !v.trim().is_empty())
    {
        eprintln!(
            "note: MOODLE_URL/MOODLE_TOKEN are set in this environment and still take \n\
             priority over any stored credential"
        );
    }
    Ok(())
}

/// Human-friendly age of an RFC 3339 timestamp ("just now", "3 h ago",
/// "2 d ago"); the raw string when it cannot be parsed.
fn age(rfc3339: &str) -> String {
    let Ok(at) = chrono::DateTime::parse_from_rfc3339(rfc3339) else {
        return format!("obtained {rfc3339}");
    };
    let elapsed = chrono::Utc::now().signed_duration_since(at);
    let hours = elapsed.num_hours();
    match hours {
        0 => "obtained just now".to_string(),
        1..=47 => format!("obtained {hours} h ago"),
        _ => format!("obtained {} d ago", hours / 24),
    }
}

/// Make a value safe inside single quotes for POSIX shells: everything
/// between single quotes is literal except the quote itself, which closes,
/// emits an escaped quote, and reopens.
fn shell_single_quoted(value: &str) -> String {
    value.replace('\'', "'\\''")
}

/// Prompt for the site URL until it looks like an http(s) URL.
fn prompt_url() -> Result<String, Box<dyn std::error::Error>> {
    // The scheme/host policy lives in `normalize_site_url` (applied after the
    // prompt returns) — the validator only catches obvious typos early.
    Text::new("Moodle URL (e.g. https://moodle.example.com)")
        .with_validator(|s: &str| {
            let s = s.trim();
            if s.is_empty() || s.contains(char::is_whitespace) {
                Ok(Validation::Invalid(
                    "enter the site URL, e.g. https://moodle.example.com (a bare host defaults to https)"
                        .into(),
                ))
            } else {
                Ok(Validation::Valid)
            }
        })
        .prompt()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .map_err(prompt_error)
}

/// Prompt for the username (must not be blank).
fn prompt_username() -> Result<String, Box<dyn std::error::Error>> {
    Text::new("Username")
        .with_validator(|s: &str| {
            if s.trim().is_empty() {
                Ok(Validation::Invalid("username cannot be empty".into()))
            } else {
                Ok(Validation::Valid)
            }
        })
        .prompt()
        .map(|s| s.trim().to_string())
        .map_err(prompt_error)
}

/// Prompt for the password. Masked display: one `*` per typed character,
/// backspace erases one — the characters themselves never reach the screen.
fn prompt_password() -> Result<String, Box<dyn std::error::Error>> {
    Password::new("Password")
        .with_display_mode(PasswordDisplayMode::Masked)
        .without_confirmation()
        .with_validator(|s: &str| {
            if s.trim().is_empty() {
                Ok(Validation::Invalid("password cannot be empty".into()))
            } else {
                Ok(Validation::Valid)
            }
        })
        .prompt()
        .map_err(prompt_error)
}

/// Turn prompt failures (Ctrl-C/Esc, or stdin not a terminal) into plain
/// advice.
fn prompt_error(err: inquire::InquireError) -> Box<dyn std::error::Error> {
    if matches!(
        err,
        inquire::InquireError::OperationCanceled | inquire::InquireError::OperationInterrupted
    ) {
        return "prompt cancelled".into();
    }
    format!(
        "could not prompt for credentials ({err}); \
         pass --url, --username and --password as flags instead"
    )
    .into()
}

#[cfg(test)]
mod tests {
    #[test]
    fn quoting_keeps_hostile_values_inert() {
        // a token from a hostile server must not break out of the quoting
        // when the printed export line is sourced: a'\''b re-enters the
        // quoting, so everything between the outer quotes stays literal.
        let hostile = "a'; rm -rf ~; '";
        let quoted = format!("'{}'", super::shell_single_quoted(hostile));
        assert_eq!(
            quoted,
            concat!("'", "a", "'\\''", "; rm -rf ~; ", "'\\''", "'")
        );
        assert_eq!(
            super::shell_single_quoted("plain-token-123"),
            "plain-token-123"
        );
    }
}
