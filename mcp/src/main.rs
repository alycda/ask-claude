//! ask-claude-mcp, the binary: an MCP server on stdio, newline-delimited
//! JSON-RPC in on stdin and out on stdout, anything else on stderr. It
//! exits 0 when stdin closes. The tools and resources it serves are in
//! docs/plans/2026-11-08-002-feat-mcp-server-plan.md; tests/protocol.rs
//! and the files after it hold it to them.

use ask_claude_mcp::{agent, events, opinion, reports, state};
use rmcp::ErrorData as McpError;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::model::{Implementation, ServerCapabilities, ServerConfig};
use rmcp::{ServerHandler, ServiceExt, tool, tool_handler, tool_router};
use tokio::io::{stdin, stdout};

use rmcp::handler::server::wrapper::Parameters;

#[derive(serde::Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct Since {
    /// only count activity on or after this date
    since: Option<String>,
}

#[derive(serde::Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct Start {
    /// what the agent should do, in full: it starts with nothing else
    prompt: String,
    /// where the session stops starting new work, in US cents at list price, at least 1; not a hard limit: the request under way still finishes. The server has a ceiling
    budget_cents: i64,
}

#[derive(serde::Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct Session {
    /// the whole session id, as agent_start answered it (sesn_...)
    session: String,
}

#[derive(serde::Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct Resume {
    /// the whole session id, as agent_start answered it (sesn_...)
    session: String,
    /// the next message to the agent
    prompt: String,
}

#[derive(serde::Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct Opinion {
    /// the whole question, with whatever it needs: the other model sees nothing else of this conversation
    prompt: String,
    /// openai (chat completions at this server's OPENAI_BASE_URL, e.g. Venice) or anthropic; openai when left out
    provider: Option<String>,
    /// the model to ask; the server's OPENAI_MODEL, or the binary's default, when left out
    model: Option<String>,
}

/// Run the binary for an agent tool. The call blocks until the binary
/// exits, which for agent_resume is the length of a turn, so it leaves the
/// async worker free for the protocol meanwhile.
fn ask_claude(args: &[&str]) -> Result<agent::Ran, String> {
    let bin = agent::binary(std::env::var_os("ASK_CLAUDE_BIN"));
    tokio::task::block_in_place(|| agent::run(&bin, args))
}

/// The run's stdout when it exited 0, else what it said on stderr.
fn printed(args: &[&str]) -> Result<String, String> {
    let ran = ask_claude(args)?;
    if ran.ok {
        Ok(ran.stdout)
    } else {
        Err(ran.why())
    }
}

fn start(
    Start {
        prompt,
        budget_cents,
    }: &Start,
) -> Result<serde_json::Value, String> {
    let prompt = agent::prompt(prompt)?;
    let ceiling = agent::ceiling(std::env::var(agent::CEILING_VAR).ok().as_deref())?;
    let cents = agent::budget(*budget_cents, ceiling)?.to_string();
    let repo = std::env::var(agent::REPO_VAR).ok();
    let id = printed(&agent::start_args(&cents, repo.as_deref(), prompt))?;
    Ok(serde_json::json!({"session": agent::session(id.trim())?}))
}

fn status(Session { session }: &Session) -> Result<serde_json::Value, String> {
    let session = agent::session(session)?;
    let list = printed(&["agent", "list"])?;
    agent::row(&list, session)
        .ok_or_else(|| format!("{session} is not among this account's 50 newest sessions"))
}

fn result(Session { session }: &Session) -> Result<String, String> {
    printed(&["agent", "history", agent::session(session)?])
}

fn resume(Resume { session, prompt }: &Resume) -> Result<String, String> {
    let session = agent::session(session)?;
    printed(&agent::resume_args(session, agent::prompt(prompt)?))
}

fn opinion(
    Opinion {
        prompt,
        provider,
        model,
    }: &Opinion,
) -> Result<String, String> {
    let prompt = agent::prompt(prompt)?;
    let provider = opinion::provider(provider.as_deref())?;
    let model = opinion::model(model.as_deref())?;
    let args = opinion::args(provider, model, prompt);
    printed(&args.iter().map(String::as_str).collect::<Vec<_>>())
}

/// A tool's answer as text, or its refusal as a tool error.
fn text(answer: Result<String, String>) -> CallToolResult {
    match answer {
        Ok(text) => CallToolResult::success(vec![ContentBlock::text(text)]),
        Err(why) => tool_error(why),
    }
}

/// A tool's answer as JSON, or its refusal as a tool error.
fn json(answer: Result<serde_json::Value, String>) -> Result<CallToolResult, McpError> {
    Ok(match answer {
        Ok(value) => CallToolResult::success(vec![ContentBlock::json(value)?]),
        Err(why) => tool_error(why),
    })
}

struct AskClaude;

#[tool_router]
impl AskClaude {
    fn events(
        &self,
        Parameters(Since { since }): Parameters<Since>,
    ) -> Result<Vec<serde_json::Value>, String> {
        let Some(dir) = state::dir(
            std::env::var("XDG_STATE_HOME").ok().as_deref(),
            std::env::var("HOME").ok().as_deref(),
        ) else {
            return Err("neither XDG_STATE_HOME nor HOME is set".into());
        };
        // self._helper();

        // read on every call: the script appends while the server runs
        let text = match std::fs::read_to_string(dir.join("events.jsonl")) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(format!("events.jsonl: {e}")),
        };
        let mut events = events::parse(&text);

        if let Some(since) = since {
            events = match events::since(events, &since) {
                Ok(events) => events,
                Err(why) => return Err(why),
            };
        }

        Ok(events)
    }

    #[tool(
        description = "Start a Managed Agents session on the prompt and answer with its id at once; the agent works on Anthropic's side, in its own sandbox, with the skills and tools its configuration gives it. Costs money: the session stops once its cost reaches budget_cents, but the request under way still finishes and is billed, so the final cost can end above budget_cents. Read it later with agent_status and agent_result.",
        annotations(read_only_hint = false, open_world_hint = true)
    )]
    fn agent_start(
        &self,
        Parameters(params): Parameters<Start>,
    ) -> Result<CallToolResult, McpError> {
        json(start(&params))
    }

    #[tool(
        description = "Whether a session is still running, what it has cost so far, and its title: one row of the account's session list.",
        annotations(read_only_hint = true, open_world_hint = true)
    )]
    fn agent_status(
        &self,
        Parameters(params): Parameters<Session>,
    ) -> Result<CallToolResult, McpError> {
        json(status(&params))
    }

    #[tool(
        description = "What a session has said so far: the messages between you and the agent, in order. A session that is still running may have more to say later.",
        annotations(read_only_hint = true, open_world_hint = true)
    )]
    fn agent_result(
        &self,
        Parameters(params): Parameters<Session>,
    ) -> Result<CallToolResult, McpError> {
        Ok(text(result(&params)))
    }

    #[tool(
        description = "Send the next message to a session and wait for the agent's reply to it, which can take minutes. Costs money, within the budget the session was started with.",
        annotations(read_only_hint = false, open_world_hint = true)
    )]
    fn agent_resume(
        &self,
        Parameters(params): Parameters<Resume>,
    ) -> Result<CallToolResult, McpError> {
        Ok(text(resume(&params)))
    }

    #[tool(
        description = "Ask another model family for its view: one turn, no tools and no history, to the provider and model named (by default openai, the chat-completions API at this server's base URL). Answers with the reply as text. Costs money at that provider's rates; the turn is saved as a chat and counted in the event log.",
        annotations(read_only_hint = false, open_world_hint = true)
    )]
    fn second_opinion(
        &self,
        Parameters(params): Parameters<Opinion>,
    ) -> Result<CallToolResult, McpError> {
        Ok(text(opinion(&params)))
    }

    #[tool(
        description = "tokens per chat; sessions take their last total",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    fn tokens_by_chat(&self, params: Parameters<Since>) -> Result<CallToolResult, McpError> {
        let report = reports::run(
            "tokens_by_chat",
            &self.events(params).expect("tokens_by_chat is a report"),
        );
        Ok(CallToolResult::success(vec![ContentBlock::json(report)?]))
    }

    #[tool(
        description = "share of input read from the cache, per model",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    fn cache_hit_by_model(&self, params: Parameters<Since>) -> Result<CallToolResult, McpError> {
        let report = reports::run(
            "cache_hit_by_model",
            &self.events(params).expect("cache_hit_by_model is a report"),
        );
        Ok(CallToolResult::success(vec![ContentBlock::json(report)?]))
    }

    #[tool(
        description = "requests, mean and max seconds, per model",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    fn seconds_by_model(&self, params: Parameters<Since>) -> Result<CallToolResult, McpError> {
        let report = reports::run(
            "seconds_by_model",
            &self.events(params).expect("seconds_by_model is a report"),
        );
        Ok(CallToolResult::success(vec![ContentBlock::json(report)?]))
    }

    #[tool(
        description = "refusals per stop category",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    fn refusals_by_category(&self, params: Parameters<Since>) -> Result<CallToolResult, McpError> {
        let report = reports::run(
            "refusals_by_category",
            &self
                .events(params)
                .expect("refusals_by_category is a report"),
        );
        Ok(CallToolResult::success(vec![ContentBlock::json(report)?]))
    }

    #[tool(
        description = "calls and tokens per advisor model",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    fn advisor_spend(&self, params: Parameters<Since>) -> Result<CallToolResult, McpError> {
        let report = reports::run(
            "advisor_spend",
            &self.events(params).expect("advisor_spend is a report"),
        );
        Ok(CallToolResult::success(vec![ContentBlock::json(report)?]))
    }
}

/// A tool error: `isError: true` with the reason as text, so the model
/// sees why (a JSON-RPC error would reach it as an opaque failure).
fn tool_error(why: impl Into<String>) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(why)])
}

#[tool_handler]
impl ServerHandler for AskClaude {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_resources()
                .build(),
        )
        .with_server_info(Implementation::new("ask-claude", "0.3.0"))
        .with_instructions("...")
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let server = AskClaude.serve((stdin(), stdout())).await?;
    server.waiting().await?;
    Ok(())
}
