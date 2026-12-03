//! second_opinion: one turn on another model family, asked from an MCP
//! client. Like the agent tools, it runs the binary (ASK_CLAUDE_BIN) with
//! the server's own environment, so these tests drive it the way
//! tests/unit/provider.bats does: ASK_CLAUDE_REPLAY answers from a recorded
//! stream, and ASK_CLAUDE_REQUEST_LOG keeps the body that would have been
//! sent. Where the turn goes (the base URL) and the key it carries are the
//! server's; a call names only the provider, the model and the prompt.

mod common;

use std::ffi::OsString;
use std::fs;
use std::path::PathBuf;

use common::{Server, StateHome, fixture, names, repo, server_bin};
use serde_json::{Value, json};

const TOOL: &str = "second_opinion";

/// The binary the tool runs: the debug build `just mcp-test` makes first,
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
    /// A server whose binary replays tests/fixtures/<replay>, with keys for
    /// both providers. `change` edits the environment: `(name, Some(value))`
    /// sets or replaces a variable, `(name, None)` removes it.
    fn with(replay: &str, change: &[(&'static str, Option<&str>)]) -> Run {
        let state = StateHome::new();
        let mut env = state.env();
        let log = state.home().join("requests.jsonl");
        env.extend([
            ("ASK_CLAUDE_BIN", binary()),
            ("ANTHROPIC_API_KEY", "sk-ant-test-not-a-key".into()),
            ("OPENAI_API_KEY", "sk-openai-test-not-a-key".into()),
            ("ASK_CLAUDE_REPLAY", fixture(replay).into_os_string()),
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

    fn new() -> Run {
        Run::with("openai/text.sse", &[])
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
    fn text(&mut self, arguments: Value) -> String {
        let result = self.server.call(TOOL, arguments);
        assert_ne!(result["isError"], json!(true), "{result}");
        assert_eq!(result["content"][0]["type"], "text", "{result}");
        result["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    }

    /// The words of a call that must be refused, as a tool error or a
    /// protocol error, before the binary sends anything.
    fn refused(&mut self, arguments: Value) -> String {
        // a tool that does not exist refuses everything, which proves nothing
        self.tool();
        let response = self.server.request(
            "tools/call",
            json!({"name": TOOL, "arguments": arguments.clone()}),
        );
        let why = match response.get("error") {
            Some(error) => error["message"].as_str().unwrap_or_default().to_string(),
            None => {
                let result = &response["result"];
                assert_eq!(
                    result["isError"],
                    json!(true),
                    "{arguments} should be refused: {response}"
                );
                result["content"][0]["text"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string()
            }
        };
        assert!(
            self.requests().is_empty(),
            "{arguments} was refused after a request: {:?}",
            self.requests()
        );
        why
    }

    fn tool(&mut self) -> Value {
        let tools = self.server.tools();
        tools
            .into_iter()
            .find(|tool| tool["name"] == TOOL)
            .unwrap_or_else(|| panic!("{TOOL} is not a tool"))
    }

    /// The one body the binary sent.
    fn sent(&self) -> Value {
        let requests = self.requests();
        assert_eq!(requests.len(), 1, "one turn, one request: {requests:?}");
        requests.into_iter().next().unwrap_or_default()
    }
}

#[test]
fn second_opinion_is_listed_beside_the_reports() {
    let mut run = Run::new();
    let listed = names(&run.server.tools());
    assert!(listed.contains(&TOOL.to_string()), "{listed:?}");
}

#[test]
fn second_opinion_says_it_asks_another_model_and_costs_money() {
    let mut run = Run::new();
    let tool = run.tool();
    let description = tool["description"].as_str().unwrap_or_default();
    assert!(description.contains("another model"), "{description}");
    assert!(description.contains("Costs money"), "{description}");
    // not read-only: it spends, and the binary saves the turn as a chat
    assert_eq!(tool["annotations"]["readOnlyHint"], false, "{tool}");
    assert_eq!(tool["annotations"]["openWorldHint"], true, "{tool}");
}

#[test]
fn second_opinion_takes_a_prompt_and_optionally_a_provider_and_a_model() {
    let mut run = Run::new();
    let tool = run.tool();
    assert_eq!(tool["inputSchema"]["required"], json!(["prompt"]), "{tool}");
    let mut properties: Vec<String> = tool["inputSchema"]["properties"]
        .as_object()
        .map(|p| p.keys().cloned().collect())
        .unwrap_or_default();
    properties.sort();
    // no base URL and no key: those are the server's environment
    assert_eq!(properties, ["model", "prompt", "provider"], "{tool}");
}

#[test]
fn second_opinion_answers_with_the_reply() {
    let mut run = Run::new();
    let text = run.text(json!({"prompt": "hi", "model": "gpt-4.1-mini"}));
    assert_eq!(text.trim_end(), "pong");
}

#[test]
fn second_opinion_is_one_turn_in_the_chat_completions_shape_by_default() {
    let mut run = Run::new();
    run.text(json!({"prompt": "hi", "model": "gpt-4.1-mini"}));
    let sent = run.sent();
    assert_eq!(sent["model"], "gpt-4.1-mini", "{sent}");
    assert_eq!(
        sent["messages"],
        json!([{"role": "user", "content": "hi"}]),
        "{sent}"
    );
    // the chat-completions field, not the Messages API's max_tokens
    assert!(sent.get("max_completion_tokens").is_some(), "{sent}");
}

#[test]
fn second_opinion_the_model_is_open_ai_models_when_the_call_names_none() {
    let mut run = Run::with(
        "openai/text.sse",
        &[("OPENAI_MODEL", Some("gemini-4-argon"))],
    );
    run.text(json!({"prompt": "hi"}));
    assert_eq!(run.sent()["model"], "gemini-4-argon");
}

#[test]
fn second_opinion_the_call_names_the_model_over_the_servers_default() {
    let mut run = Run::with(
        "openai/text.sse",
        &[("OPENAI_MODEL", Some("gemini-4-argon"))],
    );
    run.text(json!({"prompt": "hi", "model": "gpt-4.1-mini"}));
    assert_eq!(run.sent()["model"], "gpt-4.1-mini");
}

#[test]
fn second_opinion_provider_anthropic_is_a_messages_api_turn() {
    let mut run = Run::with("sse/text.sse", &[]);
    let text = run.text(json!({"prompt": "hi", "provider": "anthropic",
                                "model": "claude-haiku-5-5"}));
    assert_eq!(text.trim_end(), "pong");
    let sent = run.sent();
    assert_eq!(sent["model"], "claude-haiku-5-5", "{sent}");
    assert!(sent.get("max_tokens").is_some(), "{sent}");
}

#[test]
fn second_opinion_a_provider_the_binary_does_not_speak_is_refused() {
    let mut run = Run::new();
    for provider in ["venice", "", "openai --base-url http://example.com", "-p"] {
        let why = run.refused(json!({"prompt": "hi", "provider": provider}));
        assert!(
            why.contains("anthropic") && why.contains("openai"),
            "{provider:?}: {why}"
        );
    }
}

#[test]
fn second_opinion_without_a_prompt_or_with_an_empty_one_is_refused() {
    let mut run = Run::new();
    run.refused(json!({}));
    let why = run.refused(json!({"prompt": ""}));
    assert!(why.contains("prompt"), "{why}");
}

#[test]
fn second_opinion_an_empty_model_is_refused() {
    let mut run = Run::new();
    let why = run.refused(json!({"prompt": "hi", "model": ""}));
    assert!(why.contains("model"), "{why}");
}

#[test]
fn second_opinion_a_prompt_that_looks_like_a_flag_is_a_prompt() {
    let mut run = Run::new();
    run.text(json!({"prompt": "--help", "model": "gpt-4.1-mini"}));
    assert_eq!(
        run.sent()["messages"],
        json!([{"role": "user", "content": "--help"}])
    );
}

#[test]
fn second_opinion_a_model_that_looks_like_a_flag_is_a_model() {
    // were it read as --base-url, the gate would refuse plain http and
    // nothing would be sent
    let mut run = Run::new();
    run.text(json!({"prompt": "hi", "model": "--base-url=http://example.com"}));
    assert_eq!(run.sent()["model"], "--base-url=http://example.com");
}

#[test]
fn second_opinion_a_call_cannot_move_the_turn_or_bring_a_key() {
    // a base URL from the call would send the server's key wherever the
    // call says; plain http is what the binary's gate refuses, so a turn
    // that went through proves the call's URL was never used
    let mut run = Run::new();
    run.text(json!({"prompt": "hi", "model": "gpt-4.1-mini",
                    "base_url": "http://example.com", "api_key": "sk-from-the-call"}));
    assert_eq!(run.sent()["model"], "gpt-4.1-mini");
}

#[test]
fn second_opinion_the_key_comes_from_the_servers_environment_only() {
    let mut run = Run::with("openai/text.sse", &[("OPENAI_API_KEY", None)]);
    let why = run.refused(json!({"prompt": "hi", "api_key": "sk-from-the-call"}));
    assert!(why.contains("OPENAI_API_KEY"), "{why}");
}

#[test]
fn second_opinion_the_base_url_is_the_servers_and_passes_the_binarys_gate() {
    let mut run = Run::with(
        "openai/text.sse",
        &[("OPENAI_BASE_URL", Some("http://example.com"))],
    );
    let why = run.refused(json!({"prompt": "hi"}));
    assert!(why.contains("http"), "{why}");
}

#[test]
fn second_opinion_what_the_api_refuses_is_a_tool_error_with_its_words() {
    let mut run = Run::with("openai/error.json", &[]);
    let result = run
        .server
        .call(TOOL, json!({"prompt": "hi", "model": "gpt-nope"}));
    assert_eq!(result["isError"], json!(true), "{result}");
    let why = result["content"][0]["text"].as_str().unwrap_or_default();
    assert!(why.contains("gpt-nope"), "{why}");
}

#[test]
fn second_opinion_its_spend_is_in_the_event_log() {
    // the reports read it: a second opinion is counted like any other turn
    let mut run = Run::new();
    run.text(json!({"prompt": "hi", "model": "gpt-4.1-mini"}));
    let log = fs::read_to_string(run.state.dir().join("events.jsonl")).expect("an event line");
    let events: Vec<Value> = log
        .lines()
        .map(|l| serde_json::from_str(l).expect("JSON"))
        .collect();
    assert_eq!(events.len(), 1, "{log}");
    assert_eq!(events[0]["model"], "gpt-4.1-mini", "{log}");
    assert_eq!(events[0]["output_tokens"], 2, "{log}");
}
