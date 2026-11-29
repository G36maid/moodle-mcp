//! The CLI frontend — the same business functions the MCP tools expose,
//! dispatched as subcommands (bash-first agents, cron jobs, pipes). One
//! core, two thin frontends: `src/tools/*.rs` holds the logic; this module
//! and `tools/mod.rs` are alternative dispatchers over it.
//!
//! - JSON on stdout by default (the domain functions already return JSON
//!   values); document tools (`get-course-overview`, `get-assignment`,
//!   `fetch-file`) take `--markdown` to print the human form instead.
//! - Errors go to stderr with a plain-language message; exit 1 for Moodle /
//!   runtime failures, 2 for configuration problems.
//! - Draft-first stays mechanical: `submit-assignment` saves a draft unless
//!   `--finalize` is passed — a shell one-liner is trivially scriptable, so
//!   the guard cannot be prose.
//! - No interactive prompts inside tool commands — scripts must not hang.
//!   Credential setup happens once via `auth`.
//! - The raw escape hatch (`call_ws_function` / `list_ws_functions`) is
//!   MCP-only: it exists for schema-guided clients, and gating it behind
//!   MOODLE_ENABLE_WS_FUNCTION there would be meaningless theater here when
//!   a shell already has curl.

use std::sync::Arc;

use clap::{Parser, Subcommand};
use serde_json::{Value, json};

use crate::client::MoodleClient;
use crate::config::Config;
use crate::error::MoodleError;
use crate::session::SessionContext;
use crate::tools::{ESCAPE_HATCH_TOOLS, READ_ONLY_DISABLED_TOOLS};
use crate::tools::{
    assignments, courses, files, forums, grades, messaging, quizzes, raw, site, users,
};

#[derive(Parser)]
#[command(
    name = "moodle-mcp",
    version,
    about = "Moodle MCP server and CLI — serve MCP clients over stdio (default), or call the same tools as subcommands",
    after_help = "Credentials: `moodle-mcp auth` stores them once; MOODLE_URL/MOODLE_TOKEN override. Environment variables and tool surfaces: see the docs (configuration)."
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Subcommand)]
pub enum Command {
    /// Serve MCP over stdio — what MCP clients launch (also the default with no subcommand)
    Serve,

    /// Obtain and store the web service token, or inspect/remove it (default action: login)
    Auth {
        #[command(subcommand)]
        action: Option<AuthAction>,
    },

    /// Install the agent skill (SKILL.md) that teaches CLI-aware agents these subcommands
    Init {
        /// Print the skill to stdout instead of installing it into agent directories
        #[arg(long)]
        stdout: bool,
    },

    /// Identify the token owner (user_id, username, fullname) and the connected Moodle site/release — also a connectivity check
    Whoami,

    /// List the courses you are enrolled in (course_id, name, dates, progress)
    ListCourses {
        /// Filter courses by name (case-insensitive substring); omit for all
        #[arg(long)]
        search: Option<String>,
    },

    /// The full map of one course: sections, activities, files, assignments, quizzes, forums and graded items
    GetCourseOverview {
        /// The Moodle course id (from list-courses)
        #[arg(long)]
        course_id: i64,
        /// Print the markdown document instead of JSON
        #[arg(long)]
        markdown: bool,
    },

    /// Your timeline of deadlines: assignment due dates, quiz closes and calendar events, sorted by time
    GetSchedule {
        /// Start of the time window as a unix timestamp (seconds); defaults to now
        #[arg(long)]
        from: Option<i64>,
        /// End of the time window as a unix timestamp (seconds); defaults to now + 30 days (--days overrides)
        #[arg(long)]
        to: Option<i64>,
        /// Window length in days from now (default 30); ignored when --to is given
        #[arg(long, value_parser = clap::value_parser!(i64).range(1..))]
        days: Option<i64>,
        /// Restrict to these course ids, comma-separated (e.g. 1,2,3); omit for all enrolled courses
        #[arg(long)]
        course_ids: Option<String>,
    },

    /// One assignment's spec, status and your submission state (due date, grading, drafts, feedback)
    GetAssignment {
        /// The assignment id (from get-course-overview)
        #[arg(long)]
        assignment_id: i64,
        /// Print the markdown document instead of JSON
        #[arg(long)]
        markdown: bool,
    },

    /// Save an assignment submission as a draft (online text and/or uploaded files) — WRITE operation acting as you; finalize for grading only with --finalize
    SubmitAssignment {
        /// The assignment id (from get-course-overview)
        #[arg(long)]
        assignment_id: i64,
        /// Online-text submission content (HTML or plain text)
        #[arg(long)]
        text: Option<String>,
        /// Draft item id from upload-file (file submission)
        #[arg(long)]
        item_id: Option<i64>,
        /// Finalize the submission for grading — without it the submission stays a reversible draft
        #[arg(long)]
        finalize: bool,
    },

    /// Grades: all courses (final-grade summary) or one course (every grade item with ranges, weights, feedback)
    GetGrades {
        /// The Moodle course id; omit for a cross-course summary of final grades
        #[arg(long)]
        course_id: Option<i64>,
    },

    /// Your recent notifications (announcements, grade releases, teacher messages)
    GetNotifications {
        /// Filter by read state (true/false); omit for all
        #[arg(long)]
        read: Option<bool>,
        /// Max notifications returned (default 20)
        #[arg(long)]
        limit: Option<u32>,
    },

    /// Your messaging conversations (display name, unread state, last message, member ids)
    GetConversations {
        /// Max conversations returned (default 20)
        #[arg(long)]
        limit: Option<u32>,
    },

    /// Send a direct message to a user — WRITE operation: the message is sent as you
    SendMessage {
        /// Recipient user id (from get-conversations members / get-user)
        #[arg(long)]
        user_id: i64,
        /// Message text
        text: String,
    },

    /// List the discussions in one forum (subject, preview, author, replies, pinned/locked)
    GetForumDiscussions {
        /// The forum id (from get-course-overview)
        #[arg(long)]
        forum_id: i64,
    },

    /// Read one discussion thread: the opening post and all replies
    GetDiscussionPosts {
        /// The discussion id (from get-forum-discussions)
        #[arg(long)]
        discussion_id: i64,
    },

    /// Start a new discussion in a forum — WRITE operation: posted as you
    CreateForumDiscussion {
        /// The forum id
        #[arg(long)]
        forum_id: i64,
        /// Discussion subject
        #[arg(long)]
        subject: String,
        /// Discussion message body (plain text or HTML)
        #[arg(long)]
        message: String,
    },

    /// Reply to a forum post — WRITE operation: posted as you
    ReplyToDiscussion {
        /// The post id to reply to (from get-discussion-posts); replying to the opening post is replying to the thread
        #[arg(long)]
        post_id: i64,
        /// Reply subject
        #[arg(long)]
        subject: String,
        /// Reply message body (plain text or HTML)
        #[arg(long)]
        message: String,
    },

    /// Your attempts on a quiz: state, start/finish times, total marks (quiz-taking is intentionally not provided)
    GetQuizAttempts {
        /// The quiz id (from get-course-overview)
        #[arg(long)]
        quiz_id: i64,
    },

    /// Look up one user's profile by exact id, username, email or idnumber
    GetUser {
        /// Which field to match
        #[arg(long, value_enum)]
        field: UserField,
        /// The value of that field
        #[arg(long)]
        value: String,
    },

    /// Search users by a keyword (name or username fragment); may be permission-denied for student accounts
    SearchUsers {
        /// Search keywords — a name or username fragment; required (empty searches are rejected client-side)
        #[arg(long)]
        search: Option<String>,
        /// Max users returned (default 20)
        #[arg(long)]
        limit: Option<u32>,
    },

    /// Fetch a Moodle file and return its content as markdown (documents, HTML, text) — other binaries are rejected; use download-file
    FetchFile {
        /// Moodle file URL (from get-course-overview / get-assignment / get-discussion-posts)
        url: String,
        /// Print only the markdown/content field instead of the full JSON
        #[arg(long)]
        markdown: bool,
    },

    /// Download a Moodle file to a local path (metadata JSON only; bytes go to disk) — refuses to overwrite unless --overwrite
    DownloadFile {
        /// Moodle file URL
        url: String,
        /// Local path to write the content to
        #[arg(long)]
        save_to: String,
        /// Replace save_to if it already exists
        #[arg(long)]
        overwrite: bool,
    },

    /// Upload a local file to your draft file area and print the draft item_id for submit-assignment — WRITE operation
    UploadFile {
        /// Local file path to read and upload
        path: String,
        /// File name to store in the draft area; defaults to the file name in path
        #[arg(long)]
        filename: Option<String>,
        /// Draft item id to add to (same value for multiple files); omit to create a new draft area
        #[arg(long)]
        item_id: Option<i64>,
    },

    /// Search the raw web-service functions this token may call (case-insensitive substring) — escape-hatch discovery; requires MOODLE_ENABLE_WS_FUNCTION=true
    ListWsFunctions {
        /// Substring to match against function names (e.g. forum, assign); omitting it prints the usage hint instead
        #[arg(long)]
        query: Option<String>,
    },

    /// Call any Moodle web-service function by name with free-form JSON parameters — advanced escape hatch; requires MOODLE_ENABLE_WS_FUNCTION=true, and destructive functions take effect immediately
    CallWsFunction {
        /// The wsfunction name (from list-ws-functions)
        #[arg(long)]
        wsfunction: String,
        /// Parameters as a JSON object; nested arrays/objects are flattened to Moodle's PHP bracket notation
        #[arg(long)]
        params: Option<String>,
    },
}

#[derive(Subcommand)]
pub enum AuthAction {
    /// Obtain a web service token and store it in the credential file
    Login(LoginArgs),
    /// Show the stored credential's site, user and age (never the token)
    Status,
    /// Delete the stored credential
    Logout,
}

#[derive(Default, clap::Args)]
pub struct LoginArgs {
    /// Moodle site URL (prompted when omitted)
    #[arg(long)]
    pub url: Option<String>,
    /// Moodle username (prompted when omitted)
    #[arg(short, long)]
    pub username: Option<String>,
    /// Moodle password (prompted, masked, when omitted)
    #[arg(short, long)]
    pub password: Option<String>,
    /// Web service shortname (default: moodle_mobile_app)
    #[arg(short, long)]
    pub service: Option<String>,
    /// Allow plain http for the site URL (intranet-only sites)
    #[arg(long)]
    pub allow_http: bool,
    /// Output mode: pretty (default) masks the token; env prints a ready-to-source export line; json prints the raw response
    #[arg(short, long, value_enum)]
    pub output: Option<OutputMode>,
}

#[derive(Default, Clone, clap::ValueEnum)]
pub enum OutputMode {
    /// Store the credential and print a masked summary
    #[default]
    Pretty,
    /// Print a ready-to-source `export MOODLE_URL=… MOODLE_TOKEN=…` line
    Env,
    /// Print the raw login response JSON (contains the token — for scripting)
    Json,
}

#[derive(Clone, clap::ValueEnum)]
pub enum UserField {
    Id,
    Username,
    Email,
    Idnumber,
}

/// Dispatch a non-`serve` subcommand. `Serve` never reaches here — `main`
/// routes it — so the arm is an internal invariant, not a fallback.
pub async fn run(cmd: Command) -> Result<(), Box<dyn std::error::Error>> {
    match cmd {
        Command::Serve => unreachable!("serve is dispatched in main"),
        Command::Auth { action } => crate::auth::run_action(action).await,
        Command::Init { stdout } => init_skill(stdout),
        tool => run_tool(tool).await,
    }
}

async fn run_tool(tool: Command) -> Result<(), Box<dyn std::error::Error>> {
    crate::logging::init();
    let cfg = match Config::load() {
        Ok(cfg) => cfg,
        Err(e) => {
            eprintln!("moodle-mcp: {e}");
            std::process::exit(2);
        }
    };
    // Same policy as the MCP tool router (new_with_policy): global settings
    // decide capability on both frontends, so the CLI never widens what the
    // config hides.
    if let Some(name) = tool_name(&tool) {
        let mut disabled: Vec<(String, &str)> = cfg
            .disabled_tools
            .iter()
            .map(|t| (t.clone(), "MOODLE_DISABLE_TOOLS"))
            .collect();
        if cfg.read_only {
            disabled.extend(
                READ_ONLY_DISABLED_TOOLS
                    .iter()
                    .map(|t| (t.to_string(), "read-only mode (MOODLE_READ_ONLY=true)")),
            );
        }
        if !cfg.enable_ws_function {
            disabled.extend(ESCAPE_HATCH_TOOLS.iter().map(|t| {
                (
                    t.to_string(),
                    "escape hatch off — set MOODLE_ENABLE_WS_FUNCTION=true",
                )
            }));
        }
        if let Some((_, why)) = disabled.iter().find(|(t, _)| t == name) {
            eprintln!(
                "moodle-mcp: `{name}` is disabled by configuration ({why}) — change the setting to use it"
            );
            std::process::exit(2);
        }
    }
    let client = match MoodleClient::new(cfg.clone()) {
        Ok(c) => Arc::new(c),
        Err(e) => {
            eprintln!("moodle-mcp: {e}");
            std::process::exit(2);
        }
    };
    // Same zone resolution as serve: MOODLE_TIMEZONE if set, else detected
    // from the site — deadlines should print in the user's clock.
    crate::session::resolve_timezone(&client, cfg.timezone.as_deref(), cfg.timeout_secs).await;

    let markdown = wants_markdown(&tool);
    let result = dispatch(&client, tool).await;
    match result {
        Ok(out) => {
            // Same null-stripping as the MCP tools (finish_json): Moodle 3.7
            // omits many fields, and the two frontends must print the same
            // shape.
            let out = crate::output::strip_nulls(&out);
            if markdown && let Some(text) = out.as_str() {
                println!("{text}");
            } else {
                println!("{}", serde_json::to_string_pretty(&out)?);
            }
            Ok(())
        }
        Err(e) => {
            eprintln!("moodle-mcp: {e}");
            std::process::exit(1);
        }
    }
}

/// The snake_case MCP tool name a subcommand dispatches to. `serve`, `auth`
/// and `init` are commands, not tools, so they return `None` and never hit
/// the policy gate. Pub for the parse-level drift tests.
pub fn tool_name(tool: &Command) -> Option<&'static str> {
    Some(match tool {
        Command::Serve | Command::Auth { .. } | Command::Init { .. } => return None,
        Command::Whoami => "whoami",
        Command::ListCourses { .. } => "list_courses",
        Command::GetCourseOverview { .. } => "get_course_overview",
        Command::GetSchedule { .. } => "get_schedule",
        Command::GetAssignment { .. } => "get_assignment",
        Command::SubmitAssignment { .. } => "submit_assignment",
        Command::GetGrades { .. } => "get_grades",
        Command::GetNotifications { .. } => "get_notifications",
        Command::GetConversations { .. } => "get_conversations",
        Command::SendMessage { .. } => "send_message",
        Command::GetForumDiscussions { .. } => "get_forum_discussions",
        Command::GetDiscussionPosts { .. } => "get_discussion_posts",
        Command::CreateForumDiscussion { .. } => "create_forum_discussion",
        Command::ReplyToDiscussion { .. } => "reply_to_discussion",
        Command::GetQuizAttempts { .. } => "get_quiz_attempts",
        Command::GetUser { .. } => "get_user",
        Command::SearchUsers { .. } => "search_users",
        Command::FetchFile { .. } => "fetch_file",
        Command::DownloadFile { .. } => "download_file",
        Command::UploadFile { .. } => "upload_file",
        Command::ListWsFunctions { .. } => "list_ws_functions",
        Command::CallWsFunction { .. } => "call_ws_function",
    })
}

/// Document commands whose `--markdown` mode prints the document text
/// instead of JSON (the result Value is the string itself in that case).
fn wants_markdown(tool: &Command) -> bool {
    matches!(
        tool,
        Command::GetCourseOverview { markdown: true, .. }
            | Command::GetAssignment { markdown: true, .. }
    )
}

async fn dispatch(client: &Arc<MoodleClient>, tool: Command) -> Result<Value, MoodleError> {
    use Command::*;

    // Loaded lazily per command: many tools need nothing from site info,
    // and those commands must not pay the extra round-trip.
    macro_rules! ctx {
        () => {
            SessionContext::load(client).await?
        };
    }

    match tool {
        Serve | Auth { .. } | Init { .. } => unreachable!("non-tool subcommand"),
        Whoami => {
            let ctx = ctx!();
            let mut v = crate::tools::site::whoami_shape(ctx.raw());
            v["timezone"] = json!(crate::util::timezone().name());
            v["read_only"] = json!(Config::load().map(|c| c.read_only).unwrap_or(false));
            v["mcp_version"] = json!(env!("CARGO_PKG_VERSION"));
            Ok(v)
        }
        ListCourses { search } => {
            let ctx = ctx!();
            courses::list_courses(client, ctx.user_id(), search.as_deref()).await
        }
        GetCourseOverview {
            course_id,
            markdown,
        } => {
            let ctx = ctx!();
            let (md, structured) =
                courses::get_course_overview(client, course_id, ctx.user_id()).await?;
            Ok(if markdown {
                Value::String(md)
            } else {
                structured
            })
        }
        GetSchedule {
            from,
            to,
            days,
            course_ids,
        } => {
            // Explicit --to wins; else --days from now; else the domain
            // default (next 30 days) — mirrors the MCP tool's omission
            // semantics.
            let time_to = to.or_else(|| days.map(|d| crate::util::now_unix() + d * 86_400));
            let ids = match course_ids.as_deref().map(parse_course_ids).transpose()? {
                Some(ids) if !ids.is_empty() => ids,
                _ => {
                    let ctx = ctx!();
                    crate::session::enrolled_course_ids(client, ctx.user_id()).await?
                }
            };
            let (mut v, hints) =
                crate::tools::schedule::get_schedule(client, &ids, from, time_to).await?;
            if !hints.is_empty()
                && let Some(obj) = v.as_object_mut()
            {
                obj.insert(
                    "hints".into(),
                    Value::Array(hints.into_iter().map(Value::String).collect()),
                );
            }
            Ok(v)
        }
        GetAssignment {
            assignment_id,
            markdown,
        } => {
            let (md, structured) = assignments::get_assignment(client, assignment_id).await?;
            Ok(if markdown {
                Value::String(md)
            } else {
                structured
            })
        }
        SubmitAssignment {
            assignment_id,
            text,
            item_id,
            finalize,
        } => {
            assignments::submit_assignment(
                client,
                assignment_id,
                text.as_deref(),
                item_id,
                finalize,
            )
            .await
        }
        GetGrades { course_id } => {
            let ctx = ctx!();
            let uid = ctx.user_id();
            match grades::get_grades(client, course_id, uid).await {
                // 3.7's overview API omits course names — fill from the roster.
                Ok(v) if v["mode"] == json!("overview") => {
                    grades::enrich_overview_course_names(client, v, uid).await
                }
                other => other,
            }
        }
        GetNotifications { read, limit } => {
            let ctx = ctx!();
            let wsfunction = ctx.pick_function(&[
                "core_message_get_notifications",
                "core_message_get_messages",
                "message_popup_get_popup_notifications",
            ])?;
            // read=2 ("both") exists since Moodle 4.0; up to 3.11 the param
            // is a boolean and "omit for all" needs two merged calls.
            let read_both_supported = ctx.release_major().is_some_and(|major| major >= 4);
            messaging::get_notifications(
                client,
                &wsfunction,
                ctx.user_id(),
                read,
                limit.filter(|l| *l > 0).unwrap_or(20),
                read_both_supported,
            )
            .await
        }
        GetConversations { limit } => {
            let ctx = ctx!();
            messaging::get_conversations(
                client,
                ctx.user_id(),
                limit.filter(|l| *l > 0).unwrap_or(20),
            )
            .await
        }
        SendMessage { user_id, text } => messaging::send_message(client, user_id, &text).await,
        GetForumDiscussions { forum_id } => {
            let ctx = ctx!();
            let wsfunction = ctx.pick_function(&[
                "mod_forum_get_discussions",
                "mod_forum_get_forum_discussions",
                "mod_forum_get_forum_discussions_paginated",
            ])?;
            forums::get_forum_discussions(client, &wsfunction, forum_id).await
        }
        GetDiscussionPosts { discussion_id } => {
            forums::get_discussion_posts(client, discussion_id).await
        }
        CreateForumDiscussion {
            forum_id,
            subject,
            message,
        } => forums::create_forum_discussion(client, forum_id, &subject, &message, None).await,
        ReplyToDiscussion {
            post_id,
            subject,
            message,
        } => forums::reply_to_discussion(client, post_id, &subject, &message).await,
        GetQuizAttempts { quiz_id } => {
            let ctx = ctx!();
            quizzes::get_quiz_attempts(client, quiz_id, ctx.user_id()).await
        }
        GetUser { field, value } => {
            let field = match field {
                UserField::Id => "id",
                UserField::Username => "username",
                UserField::Email => "email",
                UserField::Idnumber => "idnumber",
            };
            users::get_user_by_field(client, field, &value).await
        }
        SearchUsers { search, limit } => {
            let ctx = ctx!();
            let wsfunction =
                ctx.pick_function(&["core_user_get_users", "core_message_message_search_users"])?;
            users::search_users(
                client,
                &wsfunction,
                ctx.user_id(),
                search.as_deref(),
                limit.filter(|l| *l > 0).unwrap_or(20),
            )
            .await
        }
        FetchFile { url, markdown } => {
            let ctx = ctx!();
            files::url_guard(client, &url, ctx.siteurl())?;
            let v = files::fetch_file(client, &url).await?;
            if markdown {
                // The payload carries the text under `markdown` (converted
                // documents) or `content` (plain text).
                let text = v
                    .get("markdown")
                    .and_then(Value::as_str)
                    .or_else(|| v.get("content").and_then(Value::as_str))
                    .ok_or_else(|| {
                        MoodleError::Config(
                            "this payload has no inline text — print the JSON form or use \
                             download-file"
                                .into(),
                        )
                    })?;
                return Ok(Value::String(text.to_string()));
            }
            Ok(v)
        }
        DownloadFile {
            url,
            save_to,
            overwrite,
        } => {
            let ctx = ctx!();
            files::url_guard(client, &url, ctx.siteurl())?;
            files::download_file(client, &url, &save_to, overwrite).await
        }
        UploadFile {
            path,
            filename,
            item_id,
        } => {
            let item_id = item_id.unwrap_or_else(crate::util::unique_item_id);
            files::upload_file_from_path(client, &path, filename.as_deref(), item_id).await
        }
        ListWsFunctions { query } => {
            let ctx = ctx!();
            let allowed = ctx.allowed_functions();
            // An empty query reaches the domain function's own usage hint —
            // the same guidance the MCP tool gives.
            site::list_ws_functions(&allowed, query.as_deref().unwrap_or(""))
        }
        CallWsFunction { wsfunction, params } => {
            let ctx = ctx!();
            let allowed = ctx.allowed_functions();
            let params = match params.as_deref() {
                None | Some("") => serde_json::json!({}),
                Some(s) => match serde_json::from_str::<Value>(s) {
                    Ok(v) if v.is_object() => v,
                    _ => {
                        return Err(MoodleError::Config(
                            "--params must be a JSON object — e.g. --params '{\"userid\": 2}'"
                                .into(),
                        ));
                    }
                },
            };
            raw::call_ws_function(client, &wsfunction, &params, &allowed).await
        }
    }
}

/// Parse a comma-separated course-id list ("1,2,3"); blanks are tolerated,
/// anything non-numeric fails with the input echoed back.
fn parse_course_ids(raw: &str) -> Result<Vec<i64>, MoodleError> {
    let ids = raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            s.parse::<i64>().map_err(|_| {
                MoodleError::Config(format!(
                    "course-ids: '{s}' is not a course id — pass comma-separated numbers \
                     (e.g. --course-ids 1,2,3)"
                ))
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(ids)
}

/// The agent skill, embedded at build time so `init` needs no network and
/// shipped binaries carry it.
pub const SKILL_MD: &str = include_str!("../skills/moodle/SKILL.md");

fn init_skill(stdout: bool) -> Result<(), Box<dyn std::error::Error>> {
    if stdout {
        println!("{SKILL_MD}");
        return Ok(());
    }
    let home = dirs::home_dir()
        .ok_or("cannot determine the home directory — use --stdout and save the output")?;
    // Install into every agent skill dir that already exists; a missing
    // agent gets instructions instead of surprise directories.
    let mut installed = Vec::new();
    for dir in [".claude/skills", ".agents/skills"] {
        let base = home.join(dir);
        if !base.exists() {
            continue;
        }
        let target = base.join("moodle");
        std::fs::create_dir_all(&target)
            .map_err(|e| format!("cannot create {}: {e}", target.display()))?;
        std::fs::write(target.join("SKILL.md"), SKILL_MD)
            .map_err(|e| format!("cannot write {}: {e}", target.join("SKILL.md").display()))?;
        installed.push(target);
    }
    if installed.is_empty() {
        eprintln!(
            "no agent skill directory found — install manually into e.g. ~/.claude/skills/moodle/SKILL.md"
        );
        eprintln!("or run `moodle-mcp init --stdout > SKILL.md` to capture the file.");
        std::process::exit(1);
    }
    for path in installed {
        println!("Installed {}", path.display());
    }
    println!("Re-run `moodle-mcp init` after upgrading to refresh the skill.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::parse_course_ids;

    #[test]
    fn course_ids_parse_with_blanks_but_reject_garbage() {
        assert_eq!(parse_course_ids(" 1, 2,3 ").unwrap(), vec![1, 2, 3]);
        let err = parse_course_ids("1,x").unwrap_err();
        assert!(err.to_string().contains("'x'"), "echo the bad token: {err}");
        assert!(parse_course_ids("").unwrap().is_empty());
    }
}
