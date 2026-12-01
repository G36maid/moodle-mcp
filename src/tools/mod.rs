//! MCP tool surface — 20 tools by default (22 with the escape hatch
//! opted in; 15 in read-only mode, 16 if the hatch is also opted in).
//!
//! All `#[tool]` methods live in the single `#[tool_router]` impl block
//! required by rmcp; business logic lives in the per-domain modules.

pub mod assignments;
pub mod courses;
pub mod files;
pub mod forums;
pub mod grades;
pub mod messaging;
pub mod quizzes;
pub mod raw;
pub mod schedule;
pub mod site;
pub mod users;

use std::sync::Arc;

use rmcp::{
    ErrorData as McpError, ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, Implementation, ServerCapabilities, ServerConfig},
    schemars, tool, tool_handler, tool_router,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::RwLock;

use crate::client::MoodleClient;
use crate::error::MoodleError;
use crate::output::{finish_doc, finish_json, finish_json_with_hints};
use crate::tools::schedule::{HINT_COURSE, HINT_TIME};

#[derive(Deserialize, schemars::JsonSchema)]
pub struct Empty {}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct ListCoursesParams {
    /// Case-insensitive course name filter
    search: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct CourseOverviewParams {
    /// Course id (from list_courses)
    course_id: i64,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct ForumDiscussionsParams {
    /// Forum id (from get_course_overview)
    forum_id: i64,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct DiscussionPostsParams {
    /// Discussion id (from get_forum_discussions)
    discussion_id: i64,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct NewDiscussionParams {
    /// Forum id
    forum_id: i64,
    /// Subject
    subject: String,
    /// Body (plain text or HTML)
    message: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct ReplyParams {
    /// Post id from get_discussion_posts (use opening_post_id to reply to the thread)
    post_id: i64,
    /// Subject
    subject: String,
    /// Body (plain text or HTML)
    message: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct AssignmentIdParams {
    /// Assignment id (from get_course_overview or get_grades)
    assignment_id: i64,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct SubmitAssignmentParams {
    /// Assignment id
    assignment_id: i64,
    /// Online text (plain text or HTML)
    text: Option<String>,
    /// Draft item_id from upload_file
    item_id: Option<i64>,
    /// Finalize for grading (when draft_required is true); default false
    finalize: Option<bool>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct FetchFileParams {
    /// Same-site Moodle file URL
    url: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct DownloadFileParams {
    /// Same-site Moodle file URL
    url: String,
    /// Local destination path
    save_to: String,
    /// Overwrite existing file (default false)
    overwrite: Option<bool>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct UploadFileParams {
    /// Local file path
    path: String,
    /// Filename in draft area (defaults to path basename)
    filename: Option<String>,
    /// Existing draft item_id to append to; omit for a new draft area
    item_id: Option<i64>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct GradesParams {
    /// Course id; omit for cross-course summary
    course_id: Option<i64>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct ScheduleParams {
    /// Window start, unix seconds (default: now)
    time_from: Option<i64>,
    /// Window end, unix seconds (default: now + 30d)
    time_to: Option<i64>,
    /// Filter by course ids (default: all enrolled)
    course_ids: Option<Vec<i64>>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct NotificationsParams {
    /// Filter by read state; omit for all
    read: Option<bool>,
    /// Max items (default 20)
    limit: Option<u32>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct ConversationsParams {
    /// Max conversations (default 20)
    limit: Option<u32>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct SendMessageParams {
    /// Recipient user id (from get_conversations or get_user)
    user_id: i64,
    /// Message text
    text: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct GetUserParams {
    /// Field to match
    field: UserField,
    /// Exact value to match
    value: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum UserField {
    Username,
    Email,
    Id,
    Idnumber,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct SearchUsersParams {
    /// Name or username keyword (required; non-empty)
    search: Option<String>,
    /// Max users (default 20)
    limit: Option<u32>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct QuizAttemptsParams {
    /// Quiz id (from get_course_overview)
    quiz_id: i64,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct RawCallParams {
    /// Moodle WS function name (from list_ws_functions)
    wsfunction: String,
    /// JSON object of parameters (nested structures are PHP-bracket flattened)
    params: Option<Value>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct ListWsFunctionsParams {
    /// Case-insensitive substring filter
    query: String,
}

/// Cache entries expire after this long: enrollment changes and function
/// toggles made during a session become visible without restarting.
const CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(600);

/// A cached value with its fill time (see [`CACHE_TTL`]).
type Cached<T> = Arc<RwLock<Option<(std::time::Instant, T)>>>;

/// The MCP server: 20 tools for a student's Moodle by default (22 once
/// the escape hatch is opted in; 15 in read-only mode, 16 if the hatch is
/// also opted in).
#[derive(Clone)]
pub struct MoodleMcp {
    client: Arc<MoodleClient>,
    site_cache: Cached<Arc<Value>>,
    courses_cache: Cached<Arc<Vec<i64>>>,
    tool_router: ToolRouter<Self>,
    read_only: bool,
}

/// Tools hidden in read-only mode (MOODLE_READ_ONLY=true): the four WRITE
/// operations, file upload (a read-only agent has no business staging files
/// on the server), and the raw escape hatch — `call_ws_function` can invoke
/// write functions directly and would bypass the restriction.
pub(crate) const READ_ONLY_DISABLED_TOOLS: &[&str] = &[
    "create_forum_discussion",
    "reply_to_discussion",
    "submit_assignment",
    "send_message",
    "upload_file",
    "call_ws_function",
];

/// The escape hatch pair, hidden unless MOODLE_ENABLE_WS_FUNCTION=true
/// opts in. Both tools travel together: a discovery tool that lists
/// functions the agent cannot then call is a dead end, not a safety
/// feature (the list is read-only, so MOODLE_READ_ONLY does not need to
/// hide it when the hatch is opted in).
pub(crate) const ESCAPE_HATCH_TOOLS: &[&str] = &["call_ws_function", "list_ws_functions"];

impl MoodleMcp {
    /// Cached `core_webservice_get_site_info` payload (identity, functions,
    /// release — the bootstrap record), refreshed every 10 minutes. The Arc
    /// keeps cache hits cheap: the payload embeds the ~350-entry function
    /// list, and cloning that on every call is pure waste.
    async fn site_info_cached(&self) -> Result<Arc<Value>, MoodleError> {
        if let Some((at, hit)) = self.site_cache.read().await.clone()
            && at.elapsed() < CACHE_TTL
        {
            return Ok(hit);
        }
        let info = Arc::new(
            self.client
                .call("core_webservice_get_site_info", &json!({}))
                .await?,
        );
        *self.site_cache.write().await = Some((std::time::Instant::now(), info.clone()));
        Ok(info)
    }

    /// The token owner's user id.
    async fn current_user_id(&self) -> Result<i64, MoodleError> {
        Ok(self
            .site_info_cached()
            .await?
            .get("userid")
            .and_then(Value::as_i64)
            .unwrap_or(0))
    }

    /// The list of WS functions enabled for this token — shared extraction
    /// with the CLI frontend ([`crate::session::function_names`]). Entries
    /// are objects `{name, version}` on every Moodle version; plain strings
    /// are tolerated.
    async fn allowed_functions(&self) -> Vec<String> {
        self.site_info_cached()
            .await
            .map(|v| crate::session::function_names(&v))
            .unwrap_or_default()
    }

    /// Resolve the WS function name for version-dependent features: the first
    /// candidate enabled for this token (optimistically the first candidate
    /// when the list is unavailable).
    async fn pick_function(&self, candidates: &[&str]) -> Result<String, MoodleError> {
        let allowed = self.allowed_functions().await;
        crate::session::pick_from_allowed(&allowed, candidates)
    }

    /// The token owner's enrolled course ids (cached, 10-minute TTL; Arc for
    /// the same reason as [`Self::site_info_cached`]).
    async fn enrolled_course_ids(&self) -> Result<Arc<Vec<i64>>, MoodleError> {
        if let Some((at, hit)) = self.courses_cache.read().await.clone()
            && at.elapsed() < CACHE_TTL
        {
            return Ok(hit);
        }
        let user_id = self.current_user_id().await?;
        let ids = Arc::new(crate::session::enrolled_course_ids(&self.client, user_id).await?);
        *self.courses_cache.write().await = Some((std::time::Instant::now(), ids.clone()));
        Ok(ids)
    }
    /// Same-site guard for the file tools: the MCP process makes requests
    /// the agent's harness cannot see or gate, so its footprint stays inside
    /// the Moodle site (plus the canonical wwwroot host from site info, for
    /// alias-configured sites). MOODLE_ALLOW_EXTERNAL_FETCH=1 opts out.
    async fn file_url_guard(&self, url: &str) -> Result<(), MoodleError> {
        let siteurl = self
            .site_info_cached()
            .await
            .ok()
            .and_then(|v| v.get("siteurl").and_then(Value::as_str).map(str::to_string));
        files::url_guard(&self.client, url, siteurl.as_deref())
    }
}

#[tool_router]
impl MoodleMcp {
    /// Build the server, optionally filtering the tool surface. Read-only
    /// mode hides the write/upload/escape-hatch tools
    /// ([READ_ONLY_DISABLED_TOOLS]); the escape hatch stays hidden unless
    /// `enable_ws_function` (MOODLE_ENABLE_WS_FUNCTION) opts in;
    /// `disabled_tools` (MOODLE_DISABLE_TOOLS) drops additional names on top
    /// — unknown names are warned about, not fatal. Disabled tools vanish
    /// from `tools/list` and calls to them are rejected by the router, so
    /// clients see the real capability surface.
    pub fn new_with_policy(
        client: Arc<MoodleClient>,
        read_only: bool,
        enable_ws_function: bool,
        disabled_tools: Vec<String>,
    ) -> Self {
        let mut tool_router = Self::tool_router();
        let mut names = disabled_tools;
        if read_only {
            names.extend(READ_ONLY_DISABLED_TOOLS.iter().map(|s| (*s).to_string()));
        }
        if !enable_ws_function {
            names.extend(ESCAPE_HATCH_TOOLS.iter().map(|s| (*s).to_string()));
        }
        for name in names {
            if !tool_router.has_route(&name) {
                tracing::warn!(
                    tool = %name,
                    "MOODLE_DISABLE_TOOLS names a tool this server does not expose — ignored"
                );
                continue;
            }
            tool_router.disable_route(name);
        }
        Self {
            client,
            site_cache: Arc::new(RwLock::new(None)),
            courses_cache: Arc::new(RwLock::new(None)),
            tool_router,
            read_only,
        }
    }

    #[tool(
        description = "Get current user, Moodle site/release, timezone, and server info.",
        annotations(read_only_hint = true)
    )]
    async fn whoami(&self, Parameters(_): Parameters<Empty>) -> Result<CallToolResult, McpError> {
        let res = self.site_info_cached().await.map(|site| {
            let mut v = site::whoami_shape(&site);
            v["timezone"] = json!(crate::util::timezone().name());
            v["read_only"] = json!(self.read_only);
            v["mcp_version"] = json!(env!("CARGO_PKG_VERSION"));
            v
        });
        finish(res)
    }

    #[tool(
        description = "List enrolled courses.",
        annotations(read_only_hint = true)
    )]
    async fn list_courses(
        &self,
        Parameters(p): Parameters<ListCoursesParams>,
    ) -> Result<CallToolResult, McpError> {
        let search = p.search;
        finish(match self.current_user_id().await {
            Ok(uid) => courses::list_courses(&self.client, uid, search.as_deref()).await,
            Err(e) => Err(e),
        })
    }

    #[tool(
        description = "Get a course's markdown overview: sections, activities, files, assignments, quizzes, forums, and grades.",
        annotations(read_only_hint = true)
    )]
    async fn get_course_overview(
        &self,
        Parameters(p): Parameters<CourseOverviewParams>,
    ) -> Result<CallToolResult, McpError> {
        let user_id = match self.current_user_id().await {
            Ok(uid) => uid,
            Err(e) => return finish(Err(e)),
        };
        match courses::get_course_overview(&self.client, p.course_id, user_id).await {
            Ok((md, structured)) => finish_doc(md, structured),
            Err(e) => finish(Err(e)),
        }
    }

    #[tool(
        description = "List discussions in a forum.",
        annotations(read_only_hint = true)
    )]
    async fn get_forum_discussions(
        &self,
        Parameters(p): Parameters<ForumDiscussionsParams>,
    ) -> Result<CallToolResult, McpError> {
        let wsfunction = self
            .pick_function(&[
                "mod_forum_get_discussions",
                "mod_forum_get_forum_discussions",
                "mod_forum_get_forum_discussions_paginated",
            ])
            .await;
        let res = match wsfunction {
            Ok(f) => forums::get_forum_discussions(&self.client, &f, p.forum_id).await,
            Err(e) => Err(e),
        };
        finish(res)
    }

    #[tool(
        description = "Read all posts in a forum discussion thread.",
        annotations(read_only_hint = true)
    )]
    async fn get_discussion_posts(
        &self,
        Parameters(p): Parameters<DiscussionPostsParams>,
    ) -> Result<CallToolResult, McpError> {
        finish(forums::get_discussion_posts(&self.client, p.discussion_id).await)
    }

    #[tool(
        description = "Start a new forum discussion. Confirm before calling.",
        annotations(destructive_hint = false)
    )]
    async fn create_forum_discussion(
        &self,
        Parameters(p): Parameters<NewDiscussionParams>,
    ) -> Result<CallToolResult, McpError> {
        finish(
            forums::create_forum_discussion(&self.client, p.forum_id, &p.subject, &p.message, None)
                .await,
        )
    }

    #[tool(
        description = "Reply to a forum post. Confirm before calling.",
        annotations(destructive_hint = false)
    )]
    async fn reply_to_discussion(
        &self,
        Parameters(p): Parameters<ReplyParams>,
    ) -> Result<CallToolResult, McpError> {
        finish(forums::reply_to_discussion(&self.client, p.post_id, &p.subject, &p.message).await)
    }

    #[tool(
        description = "Get an assignment's markdown details: prompt, files, submission state (including draft_required), grade, and feedback.",
        annotations(read_only_hint = true)
    )]
    async fn get_assignment(
        &self,
        Parameters(p): Parameters<AssignmentIdParams>,
    ) -> Result<CallToolResult, McpError> {
        match assignments::get_assignment(&self.client, p.assignment_id).await {
            Ok((md, structured)) => finish_doc(md, structured),
            Err(e) => Ok(crate::error::moodle_to_tool_result(e)),
        }
    }

    // No annotations: the spec defaults (read_only=false, destructive=true)
    // are the accurate, conservative claim — saving replaces the existing
    // submission content.
    #[tool(description = "Submit an assignment (draft by default). Confirm before calling.")]
    async fn submit_assignment(
        &self,
        Parameters(p): Parameters<SubmitAssignmentParams>,
    ) -> Result<CallToolResult, McpError> {
        finish(
            assignments::submit_assignment(
                &self.client,
                p.assignment_id,
                p.text.as_deref(),
                p.item_id,
                p.finalize.unwrap_or(false),
            )
            .await,
        )
    }

    #[tool(
        description = "Get final grades across courses, or detailed grade items for one course.",
        annotations(read_only_hint = true)
    )]
    async fn get_grades(
        &self,
        Parameters(p): Parameters<GradesParams>,
    ) -> Result<CallToolResult, McpError> {
        let res = match self.current_user_id().await {
            Ok(uid) => match grades::get_grades(&self.client, p.course_id, uid).await {
                // 3.7's overview API omits course names — fill them from the roster.
                Ok(v) if v["mode"] == json!("overview") => {
                    grades::enrich_overview_course_names(&self.client, v, uid).await
                }
                other => other,
            },
            Err(e) => Err(e),
        };
        finish(res)
    }

    #[tool(
        description = "List upcoming deadlines (assignments, quizzes, calendar events) sorted by time.",
        annotations(read_only_hint = true)
    )]
    async fn get_schedule(
        &self,
        Parameters(p): Parameters<ScheduleParams>,
    ) -> Result<CallToolResult, McpError> {
        let mut hints = Vec::new();
        if p.time_from.is_none() || p.time_to.is_none() {
            hints.push(HINT_TIME.to_string());
        }
        if p.course_ids.is_none() {
            hints.push(HINT_COURSE.to_string());
        }
        // Agent-provided course_ids win; omitted → all enrolled courses.
        let ids = match p.course_ids.clone() {
            Some(ids) if !ids.is_empty() => ids,
            _ => match self.enrolled_course_ids().await {
                Ok(ids) => ids.to_vec(),
                Err(e) => return Ok(crate::error::moodle_to_tool_result(e)),
            },
        };
        match schedule::get_schedule(&self.client, &ids, p.time_from, p.time_to).await {
            Ok((v, extra_hints)) => {
                let mut all = hints.clone();
                all.extend(extra_hints);
                finish_json_with_hints(v, &all)
            }
            Err(e) => finish(Err(e)),
        }
    }

    #[tool(
        description = "List recent notifications; use get_conversations for two-way chats.",
        annotations(read_only_hint = true)
    )]
    async fn get_notifications(
        &self,
        Parameters(p): Parameters<NotificationsParams>,
    ) -> Result<CallToolResult, McpError> {
        let wsfunction = self
            .pick_function(&[
                "core_message_get_notifications",
                "core_message_get_messages",
                // Last resort only (different response shape; handled via
                // the `notifications` key below) — keeps verified paths first.
                "message_popup_get_popup_notifications",
            ])
            .await;
        // read=2 ("both") exists since Moodle 4.0; up to 3.11 the param is
        // a boolean and "omit for all" needs two merged calls.
        let read_both_supported = self
            .site_info_cached()
            .await
            .ok()
            .and_then(|i| {
                i.get("release")
                    .and_then(Value::as_str)
                    .map(crate::util::release_major)
            })
            .flatten()
            .is_some_and(|major| major >= 4);
        let res = match wsfunction {
            Ok(f) => match self.current_user_id().await {
                Ok(uid) => {
                    messaging::get_notifications(
                        &self.client,
                        &f,
                        uid,
                        p.read,
                        p.limit.filter(|l| *l > 0).unwrap_or(20),
                        read_both_supported,
                    )
                    .await
                }
                Err(e) => Err(e),
            },
            Err(e) => Err(e),
        };
        finish(res)
    }

    #[tool(
        description = "List direct/group messaging conversations.",
        annotations(read_only_hint = true)
    )]
    async fn get_conversations(
        &self,
        Parameters(p): Parameters<ConversationsParams>,
    ) -> Result<CallToolResult, McpError> {
        let limit = p.limit.filter(|l| *l > 0).unwrap_or(20);
        let res = match self.current_user_id().await {
            Ok(uid) => messaging::get_conversations(&self.client, uid, limit).await,
            Err(e) => Err(e),
        };
        finish(res)
    }

    #[tool(
        description = "Send a direct message to a user. Confirm before calling.",
        annotations(destructive_hint = false)
    )]
    async fn send_message(
        &self,
        Parameters(p): Parameters<SendMessageParams>,
    ) -> Result<CallToolResult, McpError> {
        finish(messaging::send_message(&self.client, p.user_id, &p.text).await)
    }

    #[tool(
        description = "Look up one user by exact field; use search_users for keyword search.",
        annotations(read_only_hint = true)
    )]
    async fn get_user(
        &self,
        Parameters(p): Parameters<GetUserParams>,
    ) -> Result<CallToolResult, McpError> {
        let field = match p.field {
            UserField::Username => "username",
            UserField::Email => "email",
            UserField::Id => "id",
            UserField::Idnumber => "idnumber",
        };
        finish(users::get_user_by_field(&self.client, field, &p.value).await)
    }

    #[tool(
        description = "Search users by keyword; use get_user for exact lookups.",
        annotations(read_only_hint = true)
    )]
    async fn search_users(
        &self,
        Parameters(p): Parameters<SearchUsersParams>,
    ) -> Result<CallToolResult, McpError> {
        let wsfunction = self
            .pick_function(&["core_user_get_users", "core_message_message_search_users"])
            .await;
        let res = match wsfunction {
            Ok(f) => match self.current_user_id().await {
                Ok(uid) => {
                    users::search_users(
                        &self.client,
                        &f,
                        uid,
                        p.search.as_deref(),
                        p.limit.filter(|l| *l > 0).unwrap_or(20),
                    )
                    .await
                }
                Err(e) => Err(e),
            },
            Err(e) => Err(e),
        };
        finish(res)
    }

    #[tool(
        description = "List your attempts and scores for a quiz.",
        annotations(read_only_hint = true)
    )]
    async fn get_quiz_attempts(
        &self,
        Parameters(p): Parameters<QuizAttemptsParams>,
    ) -> Result<CallToolResult, McpError> {
        let res = match self.current_user_id().await {
            Ok(uid) => quizzes::get_quiz_attempts(&self.client, p.quiz_id, uid).await,
            Err(e) => Err(e),
        };
        finish(res)
    }

    #[tool(
        description = "Fetch a same-site Moodle document or text file as markdown; use download_file for other binaries.",
        annotations(read_only_hint = true)
    )]
    async fn fetch_file(
        &self,
        Parameters(p): Parameters<FetchFileParams>,
    ) -> Result<CallToolResult, McpError> {
        if let Err(e) = self.file_url_guard(&p.url).await {
            return finish(Err(e));
        }
        finish(files::fetch_file(&self.client, &p.url).await)
    }

    #[tool(
        description = "Download a same-site Moodle file to disk.",
        annotations(destructive_hint = false, idempotent_hint = true)
    )]
    async fn download_file(
        &self,
        Parameters(p): Parameters<DownloadFileParams>,
    ) -> Result<CallToolResult, McpError> {
        if let Err(e) = self.file_url_guard(&p.url).await {
            return finish(Err(e));
        }
        finish(
            files::download_file(
                &self.client,
                &p.url,
                &p.save_to,
                p.overwrite.unwrap_or(false),
            )
            .await,
        )
    }

    #[tool(
        description = "Upload a local file to the draft area and return item_id for submit_assignment. Confirm before calling.",
        annotations(destructive_hint = false)
    )]
    async fn upload_file(
        &self,
        Parameters(p): Parameters<UploadFileParams>,
    ) -> Result<CallToolResult, McpError> {
        let item_id = p.item_id.unwrap_or_else(crate::util::unique_item_id);
        finish(
            files::upload_file_from_path(&self.client, &p.path, p.filename.as_deref(), item_id)
                .await,
        )
    }

    // No annotations: the spec defaults (destructive=true) stay
    // conservative for an arbitrary WS surface.
    #[tool(
        description = "Call an enabled Moodle WS function by name. Confirm before destructive calls."
    )]
    async fn call_ws_function(
        &self,
        Parameters(p): Parameters<RawCallParams>,
    ) -> Result<CallToolResult, McpError> {
        let allowed = self.allowed_functions().await;
        // LLM clients sometimes serialize `params` as a JSON-encoded string.
        // Accept both an object and a string containing a JSON object, but
        // fail loudly (never silently {}) so a malformed call cannot invoke
        // the function with unintended defaults.
        let params = match p.params {
            Some(Value::String(s)) => match serde_json::from_str::<Value>(&s) {
                Ok(v) if v.is_object() => v,
                Ok(_) | Err(_) => {
                    return Ok(crate::error::moodle_to_tool_result(MoodleError::Config(
                        "params must be a JSON object (or a string containing one) — \
                         fix the arguments and retry"
                            .into(),
                    )));
                }
            },
            Some(v) => v,
            None => serde_json::json!({}),
        };
        finish(raw::call_ws_function(&self.client, &p.wsfunction, &params, &allowed).await)
    }

    #[tool(
        description = "Search Moodle WS functions enabled for this token.",
        annotations(read_only_hint = true)
    )]
    async fn list_ws_functions(
        &self,
        Parameters(p): Parameters<ListWsFunctionsParams>,
    ) -> Result<CallToolResult, McpError> {
        let allowed = self.allowed_functions().await;
        finish(site::list_ws_functions(&allowed, &p.query))
    }
}

#[tool_handler(router = self.tool_router.clone())]
impl ServerHandler for MoodleMcp {
    fn get_info(&self) -> ServerConfig {
        let mut instructions =
            "Moodle web-service tools acting as the token owner. Flow: list_courses -> \
             get_course_overview -> item tools. Confirm with the user before write operations."
                .to_string();
        if self.read_only {
            instructions.push_str(" Read-only mode is active.");
        }
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("moodle-mcp", env!("CARGO_PKG_VERSION")))
            .with_instructions(instructions)
    }
}

/// Map a domain result onto a tool result. Moodle failures become
/// tool-level errors (`isError: true`) so the model can read the message and
/// self-correct; only serialization failures become protocol errors.
fn finish(result: Result<Value, MoodleError>) -> Result<CallToolResult, McpError> {
    match result {
        Ok(v) => finish_json(v),
        Err(e) => Ok(crate::error::moodle_to_tool_result(e)),
    }
}
