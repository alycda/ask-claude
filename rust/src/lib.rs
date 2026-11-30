//! ask-claude, the library: the shape of the Rust port with the logic left
//! out (docs/plan.md, phase 4). Every function here has a bash or jq twin
//! and a golden under `../tests/fixtures/`; `tests/goldens.rs` holds them to
//! those goldens byte for byte, and `benches/goldens.rs` times them.
//!
//! The contract is the jq one: JSON in, JSON or text out, the same inputs
//! the bash `ask-claude` passes to `lib/*.jq`. How each module represents things
//! inside is the port's business; the typed SSE model in [`sse`] is a
//! starting shape, not a promise.

// An API or file input error is an exit code the bash script would give,
// never a panic (docs/plans, KTD4); tests may still unwrap.
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

pub mod cli;

/// The repository's `VERSION`, the one number `just bump` moves;
/// `Cargo.toml` carries none.
pub fn version() -> &'static str {
    include_str!("../../VERSION").trim()
}

/// the Messages API event stream, line by line.
pub mod sse;

/// fold an event stream into one message.
pub mod reassemble;

/// build the request body.
pub mod request;

/// print the stream as it arrives.
pub mod stream;

/// Managed Agents sessions.
pub mod session;

/// transport, with the replay seam the bats suite drives.
pub mod transport;

/// the checks every form runs first (`lib/config.bash`).
pub mod config;

/// chats on disk under the state directory.
pub mod history;

/// the event log (`lib/event.jq`).
pub mod event;

/// the chat loop (`chat_loop` in `lib/chat.bash`).
pub mod chat;

/// `-p openai`, the chat-completions shape.
pub mod openai;

/// `ask-claude agent`: Managed Agents sessions.
pub mod agent;

/// `--local-mcp`: a stdio MCP server that answers an agent's custom tools.
pub mod local_mcp;

/// Run the parsed CLI; the exit code is the bash script's (0 reply, 1 API
/// error, 2 bad input, 130 after Ctrl-C). The order is the script's: the
/// checks of `lib/config.bash` and the state directory for every form,
/// then the form; for the one shot, the key, `-f`, then the request; for
/// the chat loop, the key, then a new Chat; for `resume`, the Chat, then
/// the key; `list` needs no key.
pub fn run(cli: cli::Cli) -> i32 {
    let r = &cli.request;
    let cfg = match config::check(r) {
        Ok(cfg) => cfg,
        Err(refused) => return refuse(&refused),
    };
    let state = match history::state_dir() {
        Ok(state) => state,
        Err(refused) => return refuse(&refused),
    };
    let log = event::Log::new(&state, cfg.provider.base_url());
    match &cli.command {
        None => {}
        Some(cli::Command::List) => {
            print!("{}", history::list(&state));
            return 0;
        }
        Some(cli::Command::Resume { chat }) => {
            let chat = match history::find(&state, chat.as_deref()) {
                Ok(chat) => chat,
                Err(refused) => return refuse(&refused),
            };
            let Some(api_key) = need_key(&cfg.provider) else {
                return 2;
            };
            // the script would go on with a file jq cannot read and fail
            // every turn; this stops at the start instead
            let Some(turns) = history::load(&chat).filter(serde_json::Value::is_array) else {
                return refuse(&format!("cannot read {}", chat.display()));
            };
            let mut t = match open_transport(&cfg, api_key) {
                Ok(t) => t,
                Err(refused) => return refuse(&refused),
            };
            eprintln!("resuming {}", chat.display());
            eprint!("{}", history::text(&turns));
            let mut args = request_args(r, &cfg, turns);
            transport::catch_signals();
            return chat::run_loop(&mut args, &mut *t, &state, chat, &log);
        }
        Some(cli::Command::Agent(agent)) => return agent::run(agent, &cli, &cfg, &state, &log),
    }
    let Some(api_key) = need_key(&cfg.provider) else {
        return 2;
    };
    let Some(prompt) = cli.prompt.as_deref() else {
        let mut t = match open_transport(&cfg, api_key) {
            Ok(t) => t,
            Err(refused) => return refuse(&refused),
        };
        let mut args = request_args(r, &cfg, serde_json::json!([]));
        let chat = history::new_chat(&state);
        keep(&chat, &args.messages);
        transport::catch_signals();
        return chat::run_loop(&mut args, &mut *t, &state, chat, &log);
    };

    // -f: the file's contents, trailing newlines dropped as `$(cat ..)`
    // drops them, then a blank line, then the prompt
    let mut text = String::new();
    if let Some(file) = &cli.file {
        match std::fs::read(file) {
            Ok(bytes) => {
                text.push_str(String::from_utf8_lossy(&bytes).trim_end_matches('\n'));
                text.push_str("\n\n");
            }
            Err(_) => return refuse(&format!("cannot read {file}")),
        }
    }
    text.push_str(prompt);

    let mut args = request_args(
        r,
        &cfg,
        serde_json::json!([{ "role": "user", "content": text }]),
    );
    let mut t = match open_transport(&cfg, api_key) {
        Ok(t) => t,
        Err(refused) => return refuse(&refused),
    };
    transport::catch_signals();
    one_shot(&mut args, &mut *t, &state, &log)
}

/// `die` in the script: the message on stderr, exit 2.
fn refuse(message: &str) -> i32 {
    eprintln!("ask-claude: {message}");
    2
}

/// The key, or None after `need_key`'s message (lib/config.bash, word for
/// word, with the provider's variable): checked where a request can
/// happen, so `list` works without one.
fn need_key(provider: &config::Provider) -> Option<String> {
    let var = provider.key_variable();
    match std::env::var(var) {
        Ok(k) if !k.is_empty() => Some(k),
        _ => {
            refuse(&format!("no key: export {var}"));
            None
        }
    }
}

/// What every request of this run carries from the flags, around a history.
fn request_args(
    r: &cli::RequestFlags,
    cfg: &config::Config,
    messages: serde_json::Value,
) -> request::Args {
    let skills = match r.skills.as_deref() {
        Some(list) if !list.is_empty() => request::skills(list).to_string(),
        _ => String::new(),
    };
    request::Args {
        advisor: r.advisor.clone().unwrap_or_default(),
        mcp_tool: r.mcp_tool.join(" "),
        model: cfg.model.clone(),
        max_tokens: cfg.max_tokens,
        system: r.system.clone().unwrap_or_default(),
        effort: format!("{:?}", r.effort).to_lowercase(),
        skills,
        container_id: String::new(),
        web: r.web,
        // the checked list: --github's or --github_ro's URL included
        mcp: cfg.mcp.clone(),
        mcp_token: std::env::var("ASK_CLAUDE_MCP_TOKEN").unwrap_or_default(),
        messages,
        tools: Vec::new(),
    }
}

/// The API, or `ASK_CLAUDE_REPLAY`, inside the test logs, spoken to in the
/// provider's shape; `Err` is a request log that is not private.
fn open_transport(
    cfg: &config::Config,
    api_key: String,
) -> Result<Box<dyn transport::Transport + Send>, String> {
    let env_path = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from)
    };
    let inner: Box<dyn transport::Transport + Send> = match env_path("ASK_CLAUDE_REPLAY") {
        Some(path) => Box::new(transport::Replay::new(path)),
        None => Box::new(transport::Http::new(&cfg.provider, api_key)),
    };
    let logged = Box::new(transport::Logged::new(
        inner,
        env_path("ASK_CLAUDE_REQUEST_LOG"),
        env_path("ASK_CLAUDE_BETA_LOG"),
    )?);
    Ok(match cfg.provider {
        config::Provider::Anthropic { .. } => logged,
        config::Provider::OpenAiCompatible { .. } => {
            Box::new(openai::OpenAiCompatible::new(logged))
        }
    })
}

/// The `anthropic-beta` value of a request, as `call` in
/// `lib/messages.bash` sets it once per user turn: skills run in the
/// code-execution sandbox, `--mcp` needs the MCP client, and the advisor
/// beta goes with `--advisor` and also with a history that holds advisor
/// blocks (a chat resumed without `--advisor`), which the API refuses
/// without it.
fn betas(args: &request::Args) -> String {
    let mut betas = String::from("server-side-fallback-2026-07-01");
    if !args.skills.is_empty() {
        betas.push_str(",code-execution-2025-08-25");
    }
    if !args.mcp.is_empty() {
        betas.push_str(",mcp-client-2025-11-20");
    }
    if !args.advisor.is_empty()
        || args
            .messages
            .to_string()
            .contains("\"advisor_tool_result\"")
    {
        betas.push_str(",advisor-tool-2026-03-01");
    }
    betas
}

/// What came back for one send, taken a line at a time as bash's pipeline
/// takes it: `transport | tee "$log" | sse_data | jq --unbuffered -f
/// lib/stream.jq`, then `jq -s -f lib/reassemble.jq` over the same lines.
#[derive(Debug)]
struct Received {
    /// bytes of the body; none is the "no response" path (`[ -s "$log" ]`)
    bytes: usize,
    /// the body as text while no `data: ` line has come: an error body
    body: String,
    /// a `data: ` line came (`grep -q '^data: '`): the body is a stream
    sse: bool,
    /// every event, in order, for the fold; None once a `data:` line was
    /// not JSON, where the printer's jq dies and the fold's fails
    events: Option<Vec<serde_json::Value>>,
}

impl Received {
    fn new() -> Self {
        Self {
            bytes: 0,
            body: String::new(),
            sse: false,
            events: Some(Vec::new()),
        }
    }

    /// One line of the body, its newline included: printed through the
    /// printer when it is a `data:` line, and kept.
    fn take(&mut self, raw: &[u8], out: &mut dyn std::io::Write) {
        self.bytes += raw.len();
        let text = sse::decode(raw);
        let Some(json) = text.strip_prefix("data: ") else {
            if !self.sse {
                self.body.push_str(&text);
            }
            return;
        };
        self.sse = true;
        self.body.clear();
        // `read -r` in sse_data drops a last line with no newline
        let Some(json) = json.strip_suffix('\n') else {
            return;
        };
        if let Some(events) = &mut self.events {
            match reassemble::fromjson(json) {
                Ok(event) => {
                    let _ = out.write_all(stream::line(&event).as_bytes());
                    let _ = out.flush();
                    events.push(event);
                }
                Err(_) => self.events = None,
            }
        }
    }
}

/// A signal stopped the wait for the reply (KTD11).
#[derive(Debug)]
struct Interrupted;

/// Send one request and take its reply line by line as it arrives, the
/// read on a worker thread (KTD3), or stop at an interrupt.
fn exchange(
    t: &mut dyn transport::Transport,
    body: &str,
    betas: &str,
) -> Result<Received, Interrupted> {
    use transport::Next;
    let mut got = Received::new();
    let mut out = std::io::stdout().lock();
    match t.send(body, betas) {
        Ok(reply) => {
            let lines = transport::lines(reply);
            loop {
                match lines.next() {
                    Next::Line(line) => got.take(&line, &mut out),
                    Next::Failed(e) => {
                        failed(&e);
                        break;
                    }
                    Next::End => break,
                    Next::Interrupted => return Err(Interrupted),
                }
            }
        }
        Err(e) => failed(&e),
    }
    // a signal that came with the body's end or a failed read, or before a
    // send that failed: the script would be gone with its user turn
    // dangling, not rolled back after an error of its own
    if transport::interrupted() {
        return Err(Interrupted);
    }
    Ok(got)
}

/// A transport failure, the way curl -sS reports one before the script's
/// own message.
fn failed(e: &std::io::Error) {
    eprintln!("ask-claude: {}", stream::safe(&e.to_string()));
}

/// `api_error` in `lib/common.bash` as `$(api_error ...)` reads it: jq's
/// `.error.message // empty | safe` over every JSON value of the body, one
/// line each, "unreadable response" once jq fails (a value that is not
/// JSON, or not an object, or an `.error` that is not one), the trailing
/// newlines dropped; None when that leaves nothing (no `.error`, a null or
/// false message, an empty body). The Messages path and the sessions
/// requests share it.
pub(crate) fn api_error(body: &str) -> Option<String> {
    use serde_json::Value;
    let mut out = Vec::new();
    for value in serde_json::Deserializer::from_str(body).into_iter::<Value>() {
        let Ok(value) = value else {
            out.push("unreadable response".to_string());
            break;
        };
        let error = match &value {
            Value::Null => continue,
            Value::Object(o) => o.get("error").unwrap_or(&Value::Null),
            _ => {
                out.push("unreadable response".to_string());
                break;
            }
        };
        let m = match error {
            Value::Null => continue,
            Value::Object(e) => or(e.get("message").unwrap_or(&Value::Null), &Value::Null),
            _ => {
                out.push("unreadable response".to_string());
                break;
            }
        };
        if !m.is_null() {
            out.push(stream::safe(&text(m)));
        }
    }
    let joined = out.join("\n");
    let text = joined.trim_end_matches('\n');
    (!text.is_empty()).then(|| text.to_string())
}

/// R5: the one shot, as the end of the bash script runs it: a new Chat
/// holding the user turn (`args.messages`), one [`call`], and the Chat's
/// file removed when the turn left it empty, since an empty Chat leaves no
/// file.
pub fn one_shot(
    args: &mut request::Args,
    t: &mut dyn transport::Transport,
    state: &std::path::Path,
    log: &event::Log,
) -> i32 {
    let chat = history::new_chat(state);
    keep(&chat, &args.messages);
    let rc = call(args, t, &chat, log);
    if rc != 130 && args.messages.as_array().is_none_or(Vec::is_empty) {
        let _ = std::fs::remove_file(&chat);
    }
    rc
}

/// Save the Chat; a write that fails is reported and the turn goes on, as
/// a failed redirect in the script does.
pub(crate) fn keep(chat: &std::path::Path, turns: &serde_json::Value) {
    if let Err(e) = history::save(chat, turns) {
        eprintln!("ask-claude: cannot save {}: {e}", chat.display());
    }
}

/// One user turn on the Messages path, `call` in `lib/messages.bash`:
/// `args.messages` is the history, its last element the user turn, and
/// `chat` its file, written after every change. Each round's stream is
/// printed to stdout as `lib/stream.jq` prints it while it arrives, the
/// reply is appended to the history, the `[model in=..]` line goes to
/// stderr; a `pause_turn` (a server tool still working) is continued, up
/// to 8 rounds, each announced; then any `[stopped: ..]`. 0 on a reply; 1
/// on an API error or no response, with the history back to before the
/// user turn (its recorded length, not one element off, so a paused
/// round's replies go too); 130 after a signal, the file as it was, the
/// user turn dangling as a killed script leaves it. Each round is a line
/// in the event log, a failed one included.
pub fn call(
    args: &mut request::Args,
    t: &mut dyn transport::Transport,
    chat: &std::path::Path,
    log: &event::Log,
) -> i32 {
    use serde_json::Value;
    use stream::safe;

    let turns = |args: &request::Args| args.messages.as_array().map_or(0, Vec::len);
    let n0 = turns(args);
    let betas = betas(args);
    let skills = !args.skills.is_empty();
    let container = history::container_file(chat);
    let name = history::name(chat);
    let mut rounds: u64 = 0;
    // the container to run in: with skills, the chat's, kept in a file
    // beside it so files persist across turns; without, only a pause_turn
    // continuation sends one back, the container its previous round ran
    // in, and a new turn starts without one
    let mut turn_cid = String::new();
    let msg = loop {
        args.container_id = if skills {
            std::fs::read_to_string(&container)
                .map(|id| id.trim_end_matches('\n').to_string())
                .unwrap_or_default()
        } else {
            turn_cid.clone()
        };
        let t0 = std::time::Instant::now();
        let body = request::body(args);
        // what the request let the model reach, for the event log, failed
        // requests included
        let tools = or(&body["tools"], &Value::Null).clone();
        let Ok(got) = exchange(t, &body.to_string(), &betas) else {
            return 130;
        };
        let msg = match reply(&got) {
            Ok(msg) => msg,
            Err(failure) => {
                eprintln!("ask-claude: {}", failure.line());
                let seconds = t0.elapsed().as_secs();
                log.record(
                    "messages",
                    failure.input(),
                    rounds,
                    seconds,
                    failure.kind(),
                    &name,
                    &tools,
                );
                // a container the API no longer accepts would fail every
                // later turn: forget it, the next turn starts a new one
                // (only the skills container is a file)
                if skills && !args.container_id.is_empty() && failure.container_gone() {
                    let _ = std::fs::remove_file(&container);
                }
                if let Some(h) = args.messages.as_array_mut() {
                    h.truncate(n0.saturating_sub(1));
                }
                keep(chat, &args.messages);
                return 1;
            }
        };
        // the full content array, thinking blocks included, for the next turn
        if let Some(h) = args.messages.as_array_mut() {
            h.push(serde_json::json!({"role": "assistant", "content": msg["content"]}));
        }
        keep(chat, &args.messages);
        turn_cid = match or(&msg["container"]["id"], &Value::Null) {
            Value::Null => String::new(),
            id => text(id),
        };
        // a reply without -s can carry a container too (dynamic web
        // filtering); it must not replace the skills container of a chat
        // that used -s earlier, so it lives in turn_cid alone
        if skills && !turn_cid.is_empty() {
            // reported as the script's failed redirect is, and the turn goes on
            if let Err(e) = history::replace(&container, turn_cid.as_bytes()) {
                eprintln!("ask-claude: cannot save {}: {e}", container.display());
            }
        }
        let seconds = t0.elapsed().as_secs();
        eprintln!("{}", usage_line(&msg, seconds));
        log.record("messages", &msg, rounds, seconds, "", &name, &tools);
        if msg["stop_reason"] == "pause_turn" && rounds < 8 {
            rounds += 1;
            eprintln!("[pause_turn: continuing, round {rounds}]");
            continue;
        }
        break msg;
    };

    match msg["stop_reason"].as_str() {
        Some("end_turn") => {}
        Some("refusal") => eprintln!(
            "[stopped: refusal {}]",
            safe(&text(or(&msg["stop_details"]["category"], &"".into())))
        ),
        Some("max_tokens") => eprintln!("[stopped: max_tokens reached, raise --max-tokens]"),
        _ => eprintln!("[stopped: {}]", safe(&text(&msg["stop_reason"]))),
    }
    // a signal during the fold or the notices: the script would be gone
    if transport::interrupted() {
        return 130;
    }
    0
}

/// A round that gave no message, by where it stopped. An error body that
/// came before any `data:` line printed nothing; an `error` event inside a
/// stream came after its lines reached stdout. The two read the same in
/// the line `call` prints and in the event log, and only the variant tells
/// them apart.
#[derive(Debug)]
enum Failure {
    /// no bytes came: the request failed or timed out
    NoResponse,
    /// a reply that could not be folded: a `data:` line that is not JSON,
    /// or events the reassembler refuses
    Parse,
    /// an error body with no `data:` line: the API refused the request
    /// before any stream, and nothing was printed
    Refused { kind: String, message: String },
    /// an `error` event inside the stream, after its lines were printed;
    /// `folded` is the message the stream folded to, for the event log
    Stream {
        kind: String,
        message: String,
        folded: serde_json::Value,
    },
}

impl Failure {
    /// The line `call` prints, after `ask-claude: `.
    fn line(&self) -> String {
        match self {
            Failure::NoResponse => "no response (the request failed or timed out)".into(),
            Failure::Parse => "API error: the reply could not be parsed".into(),
            Failure::Refused { message, .. } | Failure::Stream { message, .. } => {
                format!("API error: {message}")
            }
        }
    }

    /// The event log's category: the API's `error.type` (or `error_kind`'s
    /// "unknown" and "unreadable"), else the script's own names.
    fn kind(&self) -> &str {
        match self {
            Failure::NoResponse => "no_response",
            Failure::Parse => "parse",
            Failure::Refused { kind, .. } | Failure::Stream { kind, .. } => kind,
        }
    }

    /// What the event log line is built from: the folded message, or null.
    fn input(&self) -> &serde_json::Value {
        const NULL: &serde_json::Value = &serde_json::Value::Null;
        match self {
            Failure::Stream { folded, .. } => folded,
            _ => NULL,
        }
    }

    /// The API no longer accepts the container the request named. The
    /// script told this by the message, not by an `error.type`, and so does
    /// this: the API's message names a container. Only the API's message is
    /// read, not the line `call` prints around it.
    fn container_gone(&self) -> bool {
        match self {
            Failure::Refused { message, .. } | Failure::Stream { message, .. } => {
                message.contains("ontainer")
            }
            Failure::NoResponse | Failure::Parse => false,
        }
    }
}

/// The message one round folds to, or its [`Failure`]. Each arm is the
/// script's: no bytes is no response; no `data:` line is an HTTP error
/// body; a reply jq cannot fold is an error, not an empty turn that
/// vanishes; an `error` event's message is an API error, and a null one is
/// none.
fn reply(got: &Received) -> Result<serde_json::Value, Failure> {
    use serde_json::Value;
    if got.bytes == 0 {
        return Err(Failure::NoResponse);
    }
    let msg = match &got.events {
        _ if !got.sse => {
            return Err(Failure::Refused {
                kind: error_kind(&got.body),
                // `[ -n "$err" ] || err="unreadable response"`
                message: api_error(&got.body).unwrap_or_else(|| "unreadable response".into()),
            });
        }
        None => return Err(Failure::Parse),
        Some(events) => reassemble::message(events).map_err(|_| Failure::Parse)?,
    };
    match or(&msg["error"]["message"], &Value::Null) {
        Value::Null => Ok(msg),
        // `$(... '.error.message // empty | safe')`: a message safe leaves
        // empty, once `$(..)` cuts its trailing newlines, is none either
        m => match stream::safe(&text(m)).trim_end_matches('\n') {
            "" => Ok(msg),
            m => Err(Failure::Stream {
                kind: error_kind(&msg.to_string()),
                message: m.to_string(),
                folded: msg,
            }),
        },
    }
}

/// `error_kind` in `lib/common.bash`, the event log's category for an
/// error body: the first JSON value's `error.type`, "unknown" for an
/// object without one, "unreadable" for anything jq cannot read that way
/// (not JSON, not an object, an `error` that is not an object).
fn error_kind(body: &str) -> String {
    use serde_json::Value;
    let mut values = serde_json::Deserializer::from_str(body).into_iter::<Value>();
    let first = match values.next() {
        Some(Ok(v)) => v,
        _ => return "unreadable".into(),
    };
    if values.any(|v| v.is_err()) {
        return "unreadable".into();
    }
    let Value::Object(o) = first else {
        return "unreadable".into();
    };
    match o.get("error").unwrap_or(&Value::Null) {
        Value::Null => "unknown".into(),
        Value::Object(e) => match or(e.get("type").unwrap_or(&Value::Null), &Value::Null) {
            Value::Null => "unknown".into(),
            // the script takes it through `$(...)`, which drops trailing
            // newlines, before `ident` tests its shape
            t => text(t).trim_end_matches('\n').to_string(),
        },
        _ => "unreadable".into(),
    }
}

/// The line `call` prints after each round: model, tokens, cache counters,
/// an advisor's own tokens (billed at its rates; the top-level usage is
/// the executor's alone), seconds.
fn usage_line(msg: &serde_json::Value, seconds: u64) -> String {
    let advisors: Vec<&serde_json::Value> = msg["usage"]["iterations"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|i| i["type"] == "advisor_message")
        .collect();
    let adv = if advisors.is_empty() {
        String::new()
    } else {
        let sum = |k: &str| -> u64 { advisors.iter().filter_map(|a| a[k].as_u64()).sum() };
        format!(
            " advisor={} in={} out={}",
            text(&advisors[0]["model"]),
            sum("input_tokens"),
            sum("output_tokens")
        )
    };
    let u = &msg["usage"];
    stream::safe(&format!(
        "[{} in={} cache_read={} cache_write={} out={}{adv} {seconds}s]",
        text(&msg["model"]),
        text(&u["input_tokens"]),
        text(or(&u["cache_read_input_tokens"], &0.into())),
        text(or(&u["cache_creation_input_tokens"], &0.into())),
        text(&u["output_tokens"]),
    ))
}

/// jq's `$a // $b`: `$b` when `$a` is null or false.
fn or<'a>(a: &'a serde_json::Value, b: &'a serde_json::Value) -> &'a serde_json::Value {
    match a {
        serde_json::Value::Null | serde_json::Value::Bool(false) => b,
        _ => a,
    }
}

/// jq's `"\(x)"` and `tostring`: a string as itself, anything else as its
/// JSON text, [`tojson`]'s (DEL escaped, as jq escapes it).
pub(crate) fn text(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.clone(),
        other => tojson(other),
    }
}

/// The host of `<scheme>://<host>...` (scheme lowercase letters), the host
/// running up to the first of `stop`; jq's `capture("^[a-z]+://(?<h>[^/]+)")`,
/// with `stop` the bracket's characters.
fn url_host<'a>(url: &'a str, stop: &[char]) -> Option<&'a str> {
    let (scheme, rest) = url.split_once("://")?;
    if scheme.is_empty() || !scheme.bytes().all(|b| b.is_ascii_lowercase()) {
        return None;
    }
    let host = &rest[..rest.find(stop).unwrap_or(rest.len())];
    (!host.is_empty()).then_some(host)
}

/// jq's `tojson` (and `jq -c`): compact JSON as serde writes it, with DEL
/// escaped as `\u007f` the way jq escapes it, so a value shown for approval
/// is the same bytes either binary shows.
pub(crate) fn tojson(v: &serde_json::Value) -> String {
    v.to_string().replace('\u{7f}', "\\u007f")
}

/// How jq 1.8 prints a number it computed (a sum, not a literal it read,
/// whose text it keeps): the shortest digits that read back as the same
/// double, in exponent form when the point would sit four or more places
/// left of them or more than fifteen past them (`1e-05`, `1e+16`, an exponent
/// of two digits or more, signed), else written out (`1000000000000000`,
/// `18446744073709552000`, `0.0001`); a whole value has no fraction, an
/// infinity is the largest double and NaN is null, as jq prints them.
pub(crate) fn jq_number(f: f64) -> String {
    if f.is_nan() {
        return "null".into();
    }
    let f = f.clamp(f64::MIN, f64::MAX);
    if f == 0.0 {
        return if f.is_sign_negative() { "-0" } else { "0" }.into();
    }
    let sign = if f < 0.0 { "-" } else { "" };
    let sci = format!("{:e}", f.abs());
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let digits = mantissa.replace('.', "");
    let n = i32::try_from(digits.len()).unwrap_or(i32::MAX);
    let point = exp + 1;
    let body = if point <= -4 || point > n + 15 {
        let (first, rest) = digits.split_at(1);
        let frac = if rest.is_empty() {
            String::new()
        } else {
            format!(".{rest}")
        };
        let esign = if exp < 0 { '-' } else { '+' };
        format!("{first}{frac}e{esign}{:02}", exp.unsigned_abs())
    } else if point <= 0 {
        format!("0.{}{digits}", "0".repeat(point.unsigned_abs() as usize))
    } else if point >= n {
        format!("{digits}{}", "0".repeat((point - n) as usize))
    } else {
        let (whole, frac) = digits.split_at(point as usize);
        format!("{whole}.{frac}")
    };
    format!("{sign}{body}")
}

/// `for_approval` in `lib/common.bash`: a value as a tool confirmation shows
/// it, its [`tojson`] with the code points `safe` would drop (C1, the nine
/// bidi formatting characters) and the invisible ones it keeps (U+061C,
/// U+200B-U+200F, U+2060-U+2064, U+FEFF) written as lowercase `\uXXXX`
/// escapes inside that same JSON. Dropped or hidden, they would show a value
/// other than the one approved; escaped, it is still one encoding of it.
pub(crate) fn for_approval(v: &serde_json::Value) -> String {
    let mut out = String::new();
    for c in tojson(v).chars() {
        match u32::from(c) {
            n @ (0x80..=0x9f
            | 0x61c
            | 0x200b..=0x200f
            | 0x202a..=0x202e
            | 0x2060..=0x2064
            | 0x2066..=0x2069
            | 0xfeff) => out.push_str(&format!("\\u{n:04x}")),
            _ => out.push(c),
        }
    }
    out
}

/// jq's `.[]?`: an array's elements, an object's values, else nothing.
pub(crate) fn each(v: &serde_json::Value) -> Vec<&serde_json::Value> {
    match v {
        serde_json::Value::Array(a) => a.iter().collect(),
        serde_json::Value::Object(o) => o.values().collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::for_approval;

    /// The bytes `jq -r "$FOR_APPROVAL"'. | for_approval'` prints for the
    /// same value: every listed code point escaped in lowercase, U+00A0
    /// (not in the set) left as it is.
    #[test]
    fn for_approval_escapes_what_the_script_escapes() {
        let v = serde_json::json!({
            "c": "a\u{2066}b\u{200f}c\u{200b}d\u{85}e\u{61c}f\u{2060}g\u{feff}h\u{80}i\u{9f}j\u{202a}k\u{2069}l\u{2067}m\u{a0}n"
        });
        let want = concat!(
            r#"{"c":"a\u2066b\u200fc\u200bd\u0085e\u061cf\u2060g\ufeffh\u0080i\u009fj\u202ak\u2069l\u2067m"#,
            "\u{a0}",
            r#"n"}"#
        );
        assert_eq!(for_approval(&v), want);
    }
}

#[cfg(test)]
mod jq_number_tests {
    use super::jq_number;

    /// `jq -nr '"\(X + 0)"'` with jq 1.8.2, X the left column.
    #[test]
    fn computed_numbers_print_as_jq_prints_them() {
        let cases: &[(f64, &str)] = &[
            (1e15, "1000000000000000"),
            (1e16, "1e+16"),
            (1.5e17, "1.5e+17"),
            (123_456_789_012_345_678.0, "123456789012345680"),
            (18_446_744_073_709_551_615.0, "18446744073709552000"),
            (1_234_567_890_123_456_789.0, "1234567890123456800"),
            (2.5, "2.5"),
            (0.1, "0.1"),
            (1e-4, "0.0001"),
            (1e-5, "1e-05"),
            (0.000_123_4, "0.0001234"),
            (5.0, "5"),
            (-1e17, "-1e+17"),
            (1.5e300, "1.5e+300"),
            (f64::INFINITY, "1.7976931348623157e+308"),
            (f64::NAN, "null"),
        ];
        for (x, want) in cases {
            assert_eq!(jq_number(*x), *want, "{x}");
        }
    }
}
