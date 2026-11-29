---
name: moodle
description: Work with the user's Moodle courses through the moodle-mcp CLI — deadlines, assignments, grades, forums, files and slides, messages. Use when the user mentions Moodle, a course site (NTNU moodle3, eLearn, E3 …), an assignment deadline, or wants course material fetched. MCP tools with the same names (snake_case) cover this surface when the CLI is unavailable.
---

# Moodle via moodle-mcp

`moodle-mcp` is a CLI (and MCP server) speaking to the user's own Moodle
account. Prefer the CLI whenever a shell is available: output is JSON,
pipes and `jq` work, nothing is truncated for schema overhead. Use the MCP
tools instead when this agent has no shell or already has the moodle MCP
server connected — same names, underscores instead of hyphens.

## Setup check

```sh
moodle-mcp auth status   # site, user, token age
```

If it reports no credential, ask the user to run `moodle-mcp auth`
(interactive, stores the credential under the platform data dir) — do not
ask them to paste tokens into chat.

## Navigation pattern

`list-courses` → `get-course-overview --course-id N` (the hub: every id
comes from here) → per-item tools.

## Command map

| MCP tool            | CLI                          |
| ------------------- | ---------------------------- |
| whoami              | whoami                       |
| list_courses        | list-courses [--search NAME] |
| get_course_overview | get-course-overview --course-id N [--markdown] |
| get_schedule        | get-schedule [--days 14] [--course-ids 1,2] [--from/-to UNIX] |
| get_assignment      | get-assignment --assignment-id N [--markdown] |
| get_grades          | get-grades [--course-id N]   |
| get_notifications   | get-notifications [--limit N] |
| get_conversations   | get-conversations [--limit N] |
| get_user            | get-user --field id|username|email|idnumber --value V |
| search_users        | search-users --search NAME   |
| get_forum_discussions | get-forum-discussions --forum-id N |
| get_discussion_posts  | get-discussion-posts --discussion-id N |
| get_quiz_attempts  | get-quiz-attempts --quiz-id N |
| fetch_file          | fetch-file URL [--markdown]  |
| download_file       | download-file URL --save-to PATH [--overwrite] |
| upload_file         | upload-file PATH [--filename F] [--item-id I] |
| submit_assignment   | submit-assignment --assignment-id N [--text T] [--item-id I] [--finalize] |
| send_message        | send-message --user-id N "text" |
| create_forum_discussion | create-forum-discussion --forum-id N --subject S --message M |
| reply_to_discussion | reply-to-discussion --post-id N --subject S --message M |
| list_ws_functions   | list-ws-functions --query KEYWORD (needs MOODLE_ENABLE_WS_FUNCTION=true) |
| call_ws_function    | call-ws-function --wsfunction NAME --params '<json>' (needs MOODLE_ENABLE_WS_FUNCTION=true) |

## Output

Every command prints JSON (pipe through `jq`); document commands
(`get-course-overview`, `get-assignment`) and `fetch-file` take
`--markdown` for the human-readable form. Errors go to stderr with a
plain-language message; exit code 2 means configuration, 1 means the call
failed.

## Safety — these act as the user

- Write commands (`submit-assignment`, `send-message`,
  `create-forum-discussion`, `reply-to-discussion`, `upload-file`) act as
  the token owner. Draft content first and confirm with the user before
  running.
- `submit-assignment` saves a reversible draft by default. Add `--finalize`
  (submits for grading) only when the user explicitly asked to submit.
- `upload-file` stages files in the user's draft area; the printed
  `item_id` feeds `submit-assignment --item-id`.
- Quiz-taking is intentionally not provided.
