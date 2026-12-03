//! The agent tools: a Managed Agents session started, watched, read and
//! continued from an MCP client. Each tool runs the binary (ASK_CLAUDE_BIN)
//! with the server's own environment, so these tests drive it the way
//! tests/unit/agent*.bats do: ASK_CLAUDE_REPLAY answers the API from a
//! fixture directory, and ASK_CLAUDE_REQUEST_LOG keeps each body that
//! would have been sent.

mod common;

use std::ffi::OsString;
use std::fs;
use std::path::PathBuf;

use common::{Server, StateHome, fixture, names, read_json, repo, server_bin};
use serde_json::{Value, json};

const TOOLS: [&str; 4] = [
    "agent_start",
    "agent_status",
    "agent_result",
    "agent_resume",
];

const SESSION: &str = "sesn_FIXTURE01";

/// The binary the tools run: the debug build `just mcp-test` makes first,
/// or ASK_CLAUDE_BIN, as tests/unit/helpers.bash reads it.
fn binary() -> OsString {
    std::env::var_os("ASK_CLAUDE_BIN")
        .unwrap_or_else(|| repo().join("rust/target/debug/ask-claude").into_os_string())
}

/// One test's server, and the request log its binary writes.
struct Run {
    state: StateHome,
    server: Server,
}

impl Run {
    /// A server whose binary replays tests/fixtures/sessions/<replay>.
    /// `change` edits the environment: `(name, Some(value))` sets or
    /// replaces a variable, `(name, None)` removes it.
    fn with(replay: &str, change: &[(&'static str, Option<&str>)]) -> Run {
        let state = StateHome::new();
        let mut env = state.env();
        let log = state.home().join("requests.jsonl");
        env.extend([
            ("ASK_CLAUDE_BIN", binary()),
            ("ANTHROPIC_API_KEY", "sk-ant-test-not-a-key".into()),
            ("ASK_CLAUDE_AGENT", "agent_FIXTURE".into()),
            ("ASK_CLAUDE_ENVIRONMENT", "env_FIXTURE".into()),
            (
                "ASK_CLAUDE_REPLAY",
                fixture(&format!("sessions/{replay}")).into_os_string(),
            ),
            ("ASK_CLAUDE_REQUEST_LOG", log.into_os_string()),
        ]);
        for (name, value) in change {
            env.retain(|(n, _)| n != name);
            if let Some(value) = value {
                env.push((name, value.into()));
            }
        }
        let mut server = Server::spawn(&server_bin(), &env);
        server.initialize();
        Run { state, server }
    }

    fn new(replay: &str) -> Run {
        Run::with(replay, &[])
    }

    fn log(&self) -> PathBuf {
        self.state.home().join("requests.jsonl")
    }

    /// The bodies the binary would have sent, in order.
    fn requests(&self) -> Vec<Value> {
        fs::read_to_string(self.log())
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).expect("a request body is JSON"))
            .collect()
    }

    /// The text of a call that must succeed.
    fn text(&mut self, tool: &str, arguments: Value) -> String {
        let result = self.server.call(tool, arguments);
        assert_ne!(result["isError"], json!(true), "{tool}: {result}");
        assert_eq!(result["content"][0]["type"], "text", "{tool}: {result}");
        result["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    }

    /// A call to a tool the server has that must be refused, as a tool error
    /// or a protocol error, before the binary sends anything.
    fn refused(&mut self, tool: &str, arguments: Value) -> String {
        // a tool that does not exist refuses everything, which proves nothing
        self.tool(tool);
        let response = self.server.request(
            "tools/call",
            json!({"name": tool, "arguments": arguments.clone()}),
        );
        let why = match response.get("error") {
            Some(error) => error["message"].as_str().unwrap_or_default().to_string(),
            None => {
                let result = &response["result"];
                assert_eq!(
                    result["isError"],
                    json!(true),
                    "{tool} {arguments} should be refused: {response}"
                );
                result["content"][0]["text"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string()
            }
        };
        assert!(
            self.requests().is_empty(),
            "{tool} {arguments} was refused after a request: {:?}",
            self.requests()
        );
        why
    }

    fn tool(&mut self, name: &str) -> Value {
        self.server
            .tools()
            .into_iter()
            .find(|tool| tool["name"] == name)
            .unwrap_or_else(|| panic!("{name} is not a tool"))
    }
}

fn required(tool: &Value) -> Vec<String> {
    tool["inputSchema"]["required"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|name| name.as_str().unwrap_or_default().to_string())
        .collect()
}

#[test]
fn agent_tools_are_listed_beside_the_reports() {
    let mut run = Run::new("detach");
    let listed = names(&run.server.tools());
    for tool in TOOLS {
        assert!(listed.contains(&tool.to_string()), "{tool} in {listed:?}");
    }
}

#[test]
fn agent_tools_say_what_they_do() {
    let mut run = Run::new("detach");
    for name in TOOLS {
        let tool = run.tool(name);
        let description = tool["description"].as_str().unwrap_or_default();
        assert!(description.len() >= 20, "{name}: {tool}");
    }
}

#[test]
fn agent_start_says_its_budget_can_be_exceeded() {
    // the API stops a session after the request that crosses the cap, not
    // before it: 31 cents were spent on a cap of 25
    let mut run = Run::new("detach");
    let tool = run.tool("agent_start");
    let description = tool["description"].as_str().unwrap_or_default();
    assert!(!description.contains("up to budget_cents"), "{description}");
    assert!(description.contains("can end above budget_cents"), "{description}");
    let cap = tool["inputSchema"]["properties"]["budget_cents"]["description"]
        .as_str()
        .unwrap_or_default();
    assert!(cap.contains("not a hard limit"), "{cap}");
}

#[test]
fn agent_start_spends_money_so_a_client_asks_first() {
    // not read-only, and it reaches past this machine: a client that reads
    // the hints asks before each call
    let mut run = Run::new("detach");
    let tool = run.tool("agent_start");
    assert_eq!(tool["annotations"]["readOnlyHint"], false, "{tool}");
    assert_eq!(tool["annotations"]["openWorldHint"], true, "{tool}");
    let mut needs = required(&tool);
    needs.sort();
    assert_eq!(needs, ["budget_cents", "prompt"], "{tool}");
    assert_eq!(
        tool["inputSchema"]["properties"]["budget_cents"]["type"], "integer",
        "{tool}"
    );
}

#[test]
fn agent_resume_spends_money_too() {
    let mut run = Run::new("chat");
    let tool = run.tool("agent_resume");
    assert_eq!(tool["annotations"]["readOnlyHint"], false, "{tool}");
    assert_eq!(tool["annotations"]["openWorldHint"], true, "{tool}");
    let mut needs = required(&tool);
    needs.sort();
    assert_eq!(needs, ["prompt", "session"], "{tool}");
}

#[test]
fn agent_status_and_result_only_read_but_not_from_this_machine() {
    let mut run = Run::new("chat");
    for name in ["agent_status", "agent_result"] {
        let tool = run.tool(name);
        assert_eq!(tool["annotations"]["readOnlyHint"], true, "{tool}");
        assert_eq!(tool["annotations"]["openWorldHint"], true, "{tool}");
        assert_eq!(required(&tool), ["session"], "{tool}");
    }
}

#[test]
fn agent_start_creates_the_session_and_answers_with_its_id() {
    let mut run = Run::new("detach");
    let text = run.text("agent_start", json!({"prompt": "ping", "budget_cents": 50}));
    let answer: Value = serde_json::from_str(&text).expect("the answer is JSON");
    assert_eq!(answer["session"], SESSION, "{text}");

    // one request, the create body an attached run sends, at this budget
    let requests = run.requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    let mut expected = read_json(&fixture("agents/create-plain.json"));
    expected["budget"]["max_list_cost"]["amount"] = json!("50");
    assert_eq!(requests[0], expected);
}

#[test]
fn agent_start_the_session_is_remembered_by_the_binary() {
    let mut run = Run::new("detach");
    run.text("agent_start", json!({"prompt": "ping", "budget_cents": 50}));
    let stub = run.state.dir().join("sessions").join(SESSION);
    assert!(stub.is_file(), "{} is not there", stub.display());
}

#[test]
fn agent_start_a_prompt_that_looks_like_a_flag_is_a_prompt() {
    for prompt in ["--budget 0", "-h", "--detach"] {
        let mut run = Run::new("detach");
        run.text("agent_start", json!({"prompt": prompt, "budget_cents": 50}));
        let requests = run.requests();
        assert_eq!(requests.len(), 1, "{prompt}: {requests:?}");
        assert_eq!(
            requests[0]["initial_events"][0]["content"][0]["text"], prompt,
            "{prompt}"
        );
        assert_eq!(
            requests[0]["budget"]["max_list_cost"]["amount"], "50",
            "{prompt}"
        );
    }
}

#[test]
fn agent_start_a_budget_above_the_ceiling_is_refused() {
    let mut run = Run::with("detach", &[("ASK_CLAUDE_MCP_MAX_BUDGET", Some("200"))]);
    let why = run.refused(
        "agent_start",
        json!({"prompt": "ping", "budget_cents": 201}),
    );
    assert!(why.contains("200"), "the refusal names the ceiling: {why}");
    // at the ceiling it runs
    run.text(
        "agent_start",
        json!({"prompt": "ping", "budget_cents": 200}),
    );
    assert_eq!(run.requests().len(), 1);
}

#[test]
fn agent_start_the_ceiling_is_100_cents_when_the_environment_sets_none() {
    let mut run = Run::new("detach");
    let why = run.refused(
        "agent_start",
        json!({"prompt": "ping", "budget_cents": 101}),
    );
    assert!(why.contains("100"), "the refusal names the ceiling: {why}");
}

#[test]
fn agent_start_a_ceiling_that_is_not_whole_cents_refuses_every_start() {
    // a typo in the server's environment must not read as "no ceiling"
    for ceiling in ["", "abc", "1.5", "-5"] {
        let mut run = Run::with("detach", &[("ASK_CLAUDE_MCP_MAX_BUDGET", Some(ceiling))]);
        let why = run.refused("agent_start", json!({"prompt": "ping", "budget_cents": 1}));
        assert!(
            why.contains("ASK_CLAUDE_MCP_MAX_BUDGET"),
            "{ceiling:?}: {why}"
        );
    }
}

#[test]
fn agent_start_no_cap_is_never_allowed() {
    // the binary reads --budget 0 as no cap at all
    let mut run = Run::with("detach", &[("ASK_CLAUDE_MCP_MAX_BUDGET", Some("500"))]);
    run.refused("agent_start", json!({"prompt": "ping", "budget_cents": 0}));
    run.refused("agent_start", json!({"prompt": "ping", "budget_cents": -1}));
}

#[test]
fn agent_start_without_a_budget_or_a_prompt_is_refused() {
    let mut run = Run::new("detach");
    run.refused("agent_start", json!({"prompt": "ping"}));
    run.refused("agent_start", json!({"budget_cents": 50}));
    run.refused("agent_start", json!({"prompt": "", "budget_cents": 50}));
}

#[test]
fn agent_start_the_key_comes_from_the_servers_environment_only() {
    let mut run = Run::with("detach", &[("ANTHROPIC_API_KEY", None)]);
    let why = run.refused(
        "agent_start",
        json!({"prompt": "ping", "budget_cents": 50, "api_key": "sk-ant-from-the-call"}),
    );
    assert!(why.contains("ANTHROPIC_API_KEY"), "{why}");
}

#[test]
fn agent_result_is_what_the_session_has_said() {
    let mut run = Run::new("chat");
    let text = run.text("agent_result", json!({"session": SESSION}));
    let history = fs::read_to_string(fixture("sessions/chat/history.txt")).expect("the golden");
    assert_eq!(text, history);
    assert!(run.requests().is_empty(), "reading sends nothing");
}

#[test]
fn agent_status_is_that_sessions_row() {
    let mut run = Run::new("chat");
    let text = run.text("agent_status", json!({"session": "sesn_FIXTURE02"}));
    let row: Value = serde_json::from_str(&text).expect("the answer is JSON");
    assert_eq!(
        row,
        json!({"session": "sesn_FIXTURE02", "status": "idle", "cost": "$0.00",
               "title": "fixture confirm"})
    );
}

#[test]
fn agent_status_a_session_the_account_does_not_list_is_a_tool_error() {
    let mut run = Run::new("chat");
    let why = run.refused("agent_status", json!({"session": "sesn_NOTLISTED"}));
    assert!(why.contains("sesn_NOTLISTED"), "{why}");
}

#[test]
fn agent_resume_sends_the_prompt_and_answers_with_the_reply() {
    let mut run = Run::new("chat");
    let text = run.text(
        "agent_resume",
        json!({"session": SESSION, "prompt": "again"}),
    );
    assert_eq!(text.trim_end(), "pong");
    let requests = run.requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert_eq!(requests[0]["events"][0]["type"], "user.message");
    assert_eq!(requests[0]["events"][0]["content"][0]["text"], "again");
}

#[test]
fn agent_resume_a_prompt_is_one_turn_whatever_it_says() {
    // the tool runs `agent resume <session> <prompt>`, one turn and no chat:
    // a line the chat would take as a command, or several lines, is text
    for prompt in ["/new", "/quit", "one\ntwo", "--force"] {
        let mut run = Run::new("chat");
        run.text(
            "agent_resume",
            json!({"session": SESSION, "prompt": prompt}),
        );
        let requests = run.requests();
        assert_eq!(requests.len(), 1, "{prompt:?}: {requests:?}");
        assert_eq!(
            requests[0]["events"][0]["content"][0]["text"], prompt,
            "{prompt:?}"
        );
    }
}

#[test]
fn agent_resume_without_a_prompt_is_refused() {
    // with no prompt the binary would open its chat and wait on stdin
    let mut run = Run::new("chat");
    run.refused("agent_resume", json!({"session": SESSION, "prompt": ""}));
    run.refused("agent_resume", json!({"session": SESSION}));
}

#[test]
fn agent_resume_what_the_api_refuses_is_a_tool_error_with_its_words() {
    let mut run = Run::new("events-refused");
    let result = run.server.call(
        "agent_resume",
        json!({"session": SESSION, "prompt": "again"}),
    );
    assert_eq!(result["isError"], json!(true), "{result}");
    let why = result["content"][0]["text"].as_str().unwrap_or_default();
    assert!(why.contains("is archived"), "{why}");
}

#[test]
fn a_session_that_is_not_a_whole_session_id_never_reaches_the_binary() {
    // a prefix is the terminal's convenience; a leading dash would be read
    // as one of the binary's flags
    let mut run = Run::new("chat");
    for session in [
        "--force",
        "-h",
        "FIXTURE0",
        "sesn_",
        "sesn_a b",
        "sesn_a/../b",
        "",
    ] {
        run.refused("agent_status", json!({"session": session}));
        run.refused("agent_result", json!({"session": session}));
        run.refused(
            "agent_resume",
            json!({"session": session, "prompt": "again"}),
        );
    }
}

#[test]
fn a_binary_that_cannot_be_run_is_a_tool_error_and_the_server_goes_on() {
    let mut run = Run::with(
        "detach",
        &[("ASK_CLAUDE_BIN", Some("/nonexistent/ask-claude"))],
    );
    let why = run.refused("agent_start", json!({"prompt": "ping", "budget_cents": 50}));
    assert!(why.contains("/nonexistent/ask-claude"), "{why}");
    assert!(!run.server.tools().is_empty(), "the server still answers");
}

#[test]
fn agent_start_mounts_the_repository_the_servers_environment_names() {
    // a mounted repository's root .claude/skills are loaded at session start
    let mut run = Run::with(
        "detach",
        &[
            ("ASK_CLAUDE_MCP_REPO", Some("owner/name@main")),
            ("GITHUB_TOKEN", Some("ghp_FIXTURE")),
        ],
    );
    run.text("agent_start", json!({"prompt": "ping", "budget_cents": 50}));
    let requests = run.requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert_eq!(
        requests[0]["resources"],
        json!([{"type": "github_repository", "url": "https://github.com/owner/name",
                "mount_path": "/workspace/name", "authorization_token": "ghp_FIXTURE",
                "checkout": {"type": "branch", "name": "main"}}])
    );
}

#[test]
fn agent_start_a_call_cannot_name_a_repository() {
    // its skills would be instructions to the agent: the server's choice only
    let mut run = Run::with("detach", &[("GITHUB_TOKEN", Some("ghp_FIXTURE"))]);
    run.text(
        "agent_start",
        json!({"prompt": "ping", "budget_cents": 50, "repo": "someone/else",
               "repository": "someone/else", "resources": [{"type": "github_repository"}]}),
    );
    let requests = run.requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert!(requests[0].get("resources").is_none(), "{}", requests[0]);
}

#[test]
fn agent_start_an_empty_repository_variable_mounts_nothing() {
    let mut run = Run::with("detach", &[("ASK_CLAUDE_MCP_REPO", Some(""))]);
    run.text("agent_start", json!({"prompt": "ping", "budget_cents": 50}));
    assert!(run.requests()[0].get("resources").is_none());
}

#[test]
fn agent_start_a_repository_without_a_token_is_refused() {
    let mut run = Run::with("detach", &[("ASK_CLAUDE_MCP_REPO", Some("owner/name"))]);
    let why = run.refused("agent_start", json!({"prompt": "ping", "budget_cents": 50}));
    assert!(why.contains("GITHUB_TOKEN"), "{why}");
}
