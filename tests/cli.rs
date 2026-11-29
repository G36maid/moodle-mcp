//! CLI parse-level tests — no network, no credentials touched. The
//! behavioral surface (draft guards, schedule window flags) is enforced
//! here so the MCP tool semantics and the subcommand semantics cannot
//! drift apart silently.

use clap::{CommandFactory, Parser};
use moodle_mcp::cli::{Cli, Command};

fn parse(args: &[&str]) -> Command {
    Cli::try_parse_from(std::iter::once("moodle-mcp").chain(args.iter().copied()))
        .unwrap()
        .command
        .expect("tool subcommand")
}

#[test]
fn bare_invocation_is_serve() {
    // Every existing client config invokes the bare binary — this must
    // never change.
    let cli = Cli::try_parse_from(["moodle-mcp"]).unwrap();
    assert!(cli.command.is_none());
}

#[test]
fn submit_assignment_is_draft_by_default() {
    // The CLI guard mirrors the MCP tool's finalize: Option<bool> → false.
    // A shell one-liner is trivially scriptable, so the guard must be
    // mechanical: no --finalize, no submission for grading.
    match parse(&["submit-assignment", "--assignment-id", "3", "--text", "hi"]) {
        Command::SubmitAssignment { finalize, .. } => {
            assert!(!finalize, "default must stay a reversible draft")
        }
        _other => panic!("wrong variant"),
    }
    match parse(&[
        "submit-assignment",
        "--assignment-id",
        "3",
        "--text",
        "hi",
        "--finalize",
    ]) {
        Command::SubmitAssignment { finalize, .. } => assert!(finalize),
        _other => panic!("wrong variant"),
    }
}

#[test]
fn schedule_days_must_be_positive() {
    assert!(Cli::try_parse_from(["moodle-mcp", "get-schedule", "--days", "0"]).is_err());
    assert!(Cli::try_parse_from(["moodle-mcp", "get-schedule", "--days", "14"]).is_ok());
}

#[test]
fn download_requires_save_to() {
    assert!(
        Cli::try_parse_from(["moodle-mcp", "download-file", "https://x/f.pdf"]).is_err(),
        "download-file without --save-to must fail at parse time"
    );
}

#[test]
fn user_field_is_a_closed_set() {
    assert!(
        Cli::try_parse_from(["moodle-mcp", "get-user", "--field", "name", "--value", "x"]).is_err()
    );
    assert!(
        Cli::try_parse_from([
            "moodle-mcp",
            "get-user",
            "--field",
            "idnumber",
            "--value",
            "x"
        ])
        .is_ok()
    );
}

#[test]
fn skill_lists_every_tool_subcommand() {
    // The skill is only useful while it matches the real surface — a new
    // subcommand without a skill row must fail here, not in the field.
    let skill = include_str!("../skills/moodle/SKILL.md");
    let cmd = <Cli as CommandFactory>::command();
    let tool_names: Vec<String> = cmd
        .get_subcommands()
        .map(|s| s.get_name().to_string())
        .filter(|n| !matches!(n.as_str(), "serve" | "auth" | "init" | "help"))
        .collect();
    assert!(
        tool_names.len() >= 20,
        "expected the full tool surface, got {tool_names:?}"
    );
    for name in &tool_names {
        assert!(
            skill.contains(name),
            "SKILL.md is missing the `{name}` subcommand"
        );
    }
}

#[test]
fn escape_hatch_subcommands_map_to_config_names() {
    // The policy gate matches tool_name() against MOODLE_DISABLE_TOOLS and
    // the built-in sets — a mapping typo would gate the wrong tool.
    for (args, name) in [
        (
            vec!["list-ws-functions", "--query", "forum"],
            "list_ws_functions",
        ),
        (
            vec![
                "call-ws-function",
                "--wsfunction",
                "core_webservice_get_site_info",
            ],
            "call_ws_function",
        ),
    ] {
        assert_eq!(
            moodle_mcp::cli::tool_name(&parse(&args)),
            Some(name),
            "{args:?} maps to the wrong tool name"
        );
    }
}
