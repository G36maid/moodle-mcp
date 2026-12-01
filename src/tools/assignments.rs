//! Assignments: one read tool (`get_assignment` — everything about a single
//! assignment) and one write tool (`submit_assignment` — text, files,
//! finalize; the whole submission chain in one call).

use serde_json::{Value, json};

use crate::client::MoodleClient;
use crate::error::MoodleError;
use crate::util::{decode_entities, html_to_markdown, truncate_chars, unique_item_id, unix_to_iso};

/// Extract file references from an assign plugin's `fileareas`.
fn files_from_plugin(plugin: &Value) -> Vec<Value> {
    plugin
        .get("fileareas")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .flat_map(|area| {
            area.get("files")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        })
        .map(|f| {
            json!({
                "filename": f.get("filename").cloned().unwrap_or(Value::Null),
                "fileurl": f.get("fileurl").cloned().unwrap_or(Value::Null),
            })
        })
        .collect()
}

/// Pull the text of the first editor field of a plugin (onlinetext answer,
/// teacher's feedback comment…).
fn text_from_plugin(plugin: &Value) -> Option<String> {
    plugin
        .get("editorfields")
        .and_then(Value::as_array)
        .and_then(|fields| fields.first())
        .and_then(|f| f.get("text"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn plugins_of(v: &Value) -> Vec<Value> {
    v.get("plugins")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

fn plugin_type(plugin: &Value) -> &str {
    plugin
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default()
}

/// `get_assignment` — everything about a single assignment in one call:
/// metadata, full description, attachments, current submission (incl. its
/// onlinetext and files), grade and feedback. Rendered as a markdown
/// document; the structured channel mirrors the same data.
pub async fn get_assignment(
    client: &MoodleClient,
    assignment_id: i64,
) -> Result<(String, Value), MoodleError> {
    // 3.7 has no "get one assignment by id" function — fetch all and filter
    // locally.
    let all: Value = client
        .call("mod_assign_get_assignments", &json!({}))
        .await?;
    let (assignment, course): (Value, Value) = all
        .get("courses")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .flat_map(|course| {
            course
                .get("assignments")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(move |a| (a, course.clone()))
        })
        .find(|(a, _)| a.get("id").and_then(Value::as_i64) == Some(assignment_id))
        .ok_or_else(|| {
            MoodleError::InvalidBody(format!(
                "assignment {assignment_id} not found among your enrolled courses' assignments"
            ))
        })?;

    let status: Value = client
        .call(
            "mod_assign_get_submission_status",
            &json!({ "assignid": assignment_id }),
        )
        .await?;

    // Modern Moodle nests everything under assignments[0]; 3.7 returns
    // lastattempt{submission} + top-level feedback. Normalize both. A null
    // submission (never submitted) is legitimate, not an error. A 3.7 site
    // also answers gradingsummary-only for a course past its end date — the
    // submission/feedback data simply stops being visible to the web
    // service, so treat that as a no-visibility state, not a protocol
    // error: the spec below still renders and grades live in get_grades.
    let concluded_no_visibility = status.get("gradingsummary").is_some()
        && status.get("lastattempt").is_none()
        && crate::util::first_of(&status, "assignments").is_none();
    let (submission, feedback, gradingstatus) =
        if let Some(a) = crate::util::first_of(&status, "assignments") {
            (
                crate::util::first_of(a, "submissions")
                    .cloned()
                    .unwrap_or(Value::Null),
                a.get("feedback").cloned().unwrap_or(Value::Null),
                a.get("gradingstatus").cloned().unwrap_or(Value::Null),
            )
        } else if let Some(la) = status.get("lastattempt") {
            (
                la.get("submission").cloned().unwrap_or(Value::Null),
                status.get("feedback").cloned().unwrap_or(Value::Null),
                la.get("gradingstatus").cloned().unwrap_or(Value::Null),
            )
        } else {
            // gradingsummary-only (concluded course on 3.7): no submission
            // or feedback is visible through the web service any more.
            (Value::Null, Value::Null, Value::Null)
        };

    let mut sub_files: Vec<Value> = Vec::new();
    let mut onlinetext: Option<String> = None;
    for plugin in plugins_of(&submission) {
        if plugin_type(&plugin) == "onlinetext" {
            onlinetext = text_from_plugin(&plugin).map(|t| html_to_markdown(&t));
        } else {
            sub_files.extend(files_from_plugin(&plugin));
        }
    }

    let raw_grade = feedback
        .get("grade")
        .and_then(|g| g.get("grade"))
        .cloned()
        .unwrap_or(Value::Null);
    // gradefordisplay is Moodle's official display string: derived from the
    // gradebook, correct for gradebook-only grades and scale grades alike
    // (present since 3.7). feedback.grade.grade stays at -1 when the grade
    // only lives in the gradebook — the sentinel Moodle renders as "-".
    // https://github.com/moodle/moodle/blob/v4.5.4/mod/assign/locallib.php#L3977
    // https://github.com/moodle/moodle/blob/v3.7.0/mod/assign/externallib.php#L2544
    let grade_display: Option<String> = feedback
        .get("gradefordisplay")
        .and_then(Value::as_str)
        .map(decode_entities);
    // Expose the raw value only when it is a real grade (>= 0): -1 is the
    // sentinel, and for scale grades the raw value is an index into the
    // scale rather than a mark.
    let grade = if raw_grade.as_f64().is_some_and(|g| g >= 0.0) {
        raw_grade
    } else {
        Value::Null
    };
    let mut fb_comment: Option<String> = None;
    let mut fb_files: Vec<Value> = Vec::new();
    for plugin in plugins_of(&feedback) {
        if plugin_type(&plugin).contains("comment") {
            fb_comment = text_from_plugin(&plugin).map(|t| html_to_markdown(&t));
        } else if plugin_type(&plugin).contains("file") {
            fb_files.extend(files_from_plugin(&plugin));
        }
    }
    let graded = grade_display.is_some() || !grade.is_null();

    let intro_md = assignment
        .get("intro")
        .and_then(Value::as_str)
        .map(html_to_markdown)
        .unwrap_or_default();
    let attachments: Vec<Value> = assignment
        .get("introattachments")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|f| {
            json!({
                "filename": f.get("filename").cloned().unwrap_or(Value::Null),
                "fileurl": f.get("fileurl").cloned().unwrap_or(Value::Null),
                "filesize": f.get("filesize").cloned().unwrap_or(Value::Null),
            })
        })
        .collect();

    let draft_required = assignment.get("submissiondraft").and_then(Value::as_i64) == Some(1);
    let submission_status = if concluded_no_visibility {
        "unavailable — the course has ended".to_string()
    } else {
        submission
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or(if draft_required {
                "not started"
            } else {
                "no submission yet"
            })
            .to_string()
    };

    let course_name = course.get("fullname").cloned().unwrap_or(Value::Null);
    let course_id = assignment.get("course").cloned().unwrap_or(Value::Null);
    let attempt_number = submission
        .get("attemptnumber")
        .cloned()
        .unwrap_or(Value::Null);
    // Modern shapes carry `previousattempts` at the top level; 3.7's
    // submission_status omits it entirely.
    let prev_count = status
        .get("previousattempts")
        .and_then(Value::as_array)
        .map_or(0, |a| a.len());

    let mut structured = json!({
        "assignment_id": assignment_id,
        "cmid": assignment.get("cmid").cloned().unwrap_or(Value::Null),
        "course_id": course_id,
        "course": course_name,
        "name": assignment.get("name").cloned().unwrap_or(Value::Null),
        "times": {
            "opens": unix_to_iso(assignment.get("allowsubmissionsfromdate").cloned().unwrap_or(Value::Null)),
            "due": unix_to_iso(assignment.get("duedate").cloned().unwrap_or(Value::Null)),
            "cutoff": unix_to_iso(assignment.get("cutoffdate").cloned().unwrap_or(Value::Null)),
        },
        "draft_required": draft_required,
        "description_markdown": intro_md,
        "attachments": attachments,
        "submission": {
            "status": submission_status,
            "attempt_number": attempt_number,
            "previous_attempts": prev_count,
            "onlinetext": onlinetext,
            "files": sub_files,
        },
        "graded": graded,
        "grading_status": gradingstatus,
        "grade": grade,
        "grade_display": grade_display,
        "feedback_comment": fb_comment,
        "feedback_files": fb_files,
    });
    if concluded_no_visibility {
        structured.as_object_mut().unwrap().insert(
            "submission_note".into(),
            json!(
                "the course has ended — Moodle no longer exposes submission or feedback \
                 data for it; final grades are in get_grades"
            ),
        );
    }

    let iso = |v: &Value| v.as_str().unwrap_or("—").to_string();
    let mut md = String::new();
    md.push_str(&format!(
        "# {} — assignment_id: {assignment_id}\n\n",
        assignment
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("?")
    ));
    md.push_str(&format!(
        "**Course**: {} (course_id: {course_id})\n\n",
        course_name.as_str().unwrap_or("?")
    ));
    md.push_str(&format!(
        "**Opens**: {} · **Due**: {} · **Cutoff**: {}\n\n",
        iso(&structured["times"]["opens"]),
        iso(&structured["times"]["due"]),
        iso(&structured["times"]["cutoff"]),
    ));
    if concluded_no_visibility {
        md.push_str(
            "> The course has ended — Moodle no longer exposes this assignment's \
             submission or feedback data through the web service. Final grades: \
             `get_grades` with this course_id.\n\n",
        );
    }
    md.push_str(&format!(
        "**Submission**: {} · **Draft required**: {} · **Attempts**: {} (previous: {prev_count}) · **Graded**: {}\n\n",
        submission_status,
        if draft_required { "yes — call submit_assignment with finalize=true to turn in" } else { "no" },
        attempt_number,
        graded,
    ));

    if !intro_md.is_empty() {
        md.push_str("## Description\n\n");
        md.push_str(&truncate_chars(&intro_md, 4000));
        md.push_str("\n\n");
    }
    if !attachments.is_empty() {
        md.push_str("## Attachments (fetch with fetch_file)\n");
        for a in &attachments {
            md.push_str(&format!(
                "- {} — {}\n",
                a["filename"].as_str().unwrap_or("?"),
                a["fileurl"].as_str().unwrap_or("?"),
            ));
        }
        md.push('\n');
    }
    md.push_str("## My submission\n\n");
    if let Some(text) = &onlinetext {
        md.push_str(&format!("**Online text**:\n\n{text}\n\n"))
    }
    if !sub_files.is_empty() {
        md.push_str("**Files**:\n");
        for f in &sub_files {
            md.push_str(&format!(
                "- {} — {}\n",
                f["filename"].as_str().unwrap_or("?"),
                f["fileurl"].as_str().unwrap_or("")
            ));
        }
        md.push('\n');
    }
    if graded {
        md.push_str("## Grade & feedback\n\n");
        // Use the display string; fall back to the raw value, never the
        // sentinel. (Also avoids printing the raw JSON quotes a `Value`
        // would carry into format!.)
        let grade_line = grade_display
            .clone()
            .or_else(|| grade.as_str().map(str::to_string))
            .unwrap_or_else(|| "—".into());
        md.push_str(&format!("**Grade**: {grade_line}\n\n"));
        if let Some(c) = &fb_comment {
            md.push_str(&format!("**Teacher's comment**: {c}\n\n"));
        }
        if !fb_files.is_empty() {
            md.push_str("**Feedback files**:\n");
            for f in &fb_files {
                md.push_str(&format!(
                    "- {} — {}\n",
                    f["filename"].as_str().unwrap_or("?"),
                    f["fileurl"].as_str().unwrap_or("")
                ));
            }
        }
    } else if concluded_no_visibility {
        md.push_str("_Submission and feedback data are unavailable for this ended course._\n");
    } else if submission.is_null() {
        md.push_str("_Not submitted yet._\n");
    }

    Ok((md, structured))
}

/// `submit_assignment` — the single write: save an onlinetext and/or draft
/// files as the submission, optionally finalizing it for grading.
/// Returns pure results (read back with `get_assignment`).
pub async fn submit_assignment(
    client: &MoodleClient,
    assignment_id: i64,
    text: Option<&str>,
    item_id: Option<i64>,
    finalize: bool,
) -> Result<Value, MoodleError> {
    if text.is_none() && item_id.is_none() {
        return Err(MoodleError::Config(
            "provide text (online text) and/or item_id (draft files) to submit".into(),
        ));
    }
    if let Some(t) = text
        && t.trim().is_empty()
    {
        return Err(MoodleError::Config(
            "text is empty — refusing to overwrite the online text with blank content \
             (pass real content, or use item_id only for file submissions)"
                .into(),
        ));
    }
    let mut plugindata = json!({});
    if let Some(t) = text {
        plugindata["onlinetext_editor"] = json!({
            "text": t,
            "format": 1, // FORMAT_HTML
            "itemid": unique_item_id(),
        });
    }
    if let Some(id) = item_id {
        plugindata["files_filemanager"] = json!(id);
    }
    let _: Value = client
        .call(
            "mod_assign_save_submission",
            &json!({ "assignmentid": assignment_id, "plugindata": plugindata }),
        )
        .await?;

    let mut out = json!({
        "saved": true,
        "assignment_id": assignment_id,
        "submitted_for_grading": false,
    });
    if finalize {
        let _: Value = client
            .call(
                "mod_assign_submit_for_grading",
                &json!({
                    "assignmentid": assignment_id,
                    "acceptsubmissionstatement": true
                }),
            )
            .await?;
        out["submitted_for_grading"] = json!(true);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_files_and_text_from_plugins() {
        let submission = json!({
            "plugins": [
                {"type": "onlinetext", "editorfields": [{"name": "onlinetext", "text": "<p>my answer</p>"}]},
                {"type": "file", "fileareas": [{"area": "submission_files", "files": [
                    {"filename": "a.pdf", "fileurl": "https://x/pluginfile.php/1"}
                ]}]}
            ]
        });
        let mut files = Vec::new();
        let mut text = None;
        for plugin in plugins_of(&submission) {
            if plugin_type(&plugin) == "onlinetext" {
                text = text_from_plugin(&plugin);
            } else {
                files.extend(files_from_plugin(&plugin));
            }
        }
        assert_eq!(text.as_deref(), Some("<p>my answer</p>"));
        assert_eq!(files.len(), 1);
        assert_eq!(files[0]["filename"], json!("a.pdf"));
    }
}
