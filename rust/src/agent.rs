//! `ask-claude agent`: a Managed Agents session (CONCEPTS.md, Session),
//! the twin of `lib/agent-turn.bash`, the requests of
//! `lib/agent-api.bash`, and the `agent` arms of the script. A turn opens
//! the session's stream, sends what the turn says, prints until the first
//! idle, folds what it read ([`session::fold`]) and answers what the
//! session waits on, until it waits on nothing more.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use crate::cli::{AgentArgs, AgentCommand, Cli};
use crate::local_mcp::LocalMcp;
use crate::stream::safe;
use crate::transport;
use crate::transport::sessions::{self, Sessions};
use crate::turn::{self, Hooks, Outcome, Start, Stop, Turn, dollars, id_of};
use crate::{api_error, each};
use crate::{config, event, session};

/// Run `ask-claude agent ...`: the exit code is the script's (0, 1 for an
/// API or session error, 2 for bad input), and 130 after Ctrl-C (R6).
pub fn run(
    args: &AgentArgs,
    cli: &Cli,
    cfg: &config::Config,
    state: &Path,
    log: &event::Log,
) -> i32 {
    if !matches!(cfg.provider, config::Provider::Anthropic { .. }) {
        return crate::refuse("agent runs Managed Agents sessions, which only -p anthropic has");
    }
    let sessions = state.join("sessions");
    match &args.command {
        None => {}
        Some(AgentCommand::List) => return list(cfg),
        Some(AgentCommand::Resume { session }) => {
            // the session first, as `agent resume` finds it before the checks
            let id = match session::find(&sessions, session) {
                Ok(id) => id,
                Err(refused) => return crate::refuse(&refused),
            };
            let mut agent = match Agent::new(args, cli, cfg, sessions, log) {
                Ok(agent) => agent,
                Err(code) => return code,
            };
            eprintln!("resuming {id}");
            if let Some(text) = agent.history(&id) {
                eprint!("{text}");
            }
            return agent.chat(Some(id));
        }
        Some(AgentCommand::Budget { session, cents }) => {
            return budget(cfg, &sessions, session, cents);
        }
        Some(AgentCommand::Archive { session }) => return archive(cfg, &sessions, session),
        Some(AgentCommand::Trace { session }) => return trace(&sessions, session),
        Some(AgentCommand::Files { session, name }) => {
            return files(cfg, &sessions, session, name, args.force);
        }
        Some(AgentCommand::Tools) => return tools(args),
    }
    let mut agent = match Agent::new(args, cli, cfg, sessions, log) {
        Ok(agent) => agent,
        Err(code) => return code,
    };
    if let Some(file) = &cli.file
        && !agent.upload(file)
    {
        return 1;
    }
    match &args.prompt {
        Some(prompt) => agent.one_shot(prompt),
        None => agent.chat(None),
    }
}

/// `agent list`, `session_list`: the API's sessions, newest first, one
/// line each, `id  status  cost  title`, through safe; 0 whatever the API
/// said, as the script's `exit 0` after it.
fn list(cfg: &config::Config) -> i32 {
    let mut t = match connect(cfg) {
        Ok(t) => t,
        Err(code) => return code,
    };
    let page = request(&mut *t, "GET", "/sessions?order=desc&limit=50", None);
    if let Some(err) = api_error(&page) {
        eprintln!("ask-claude: API error: {err}");
        return 0;
    }
    let Ok(page) = serde_json::from_str::<Value>(&page) else {
        return 0;
    };
    let cell = |v: &Value| match v {
        Value::Null => String::new(),
        v => crate::text(v),
    };
    for s in each(&page["data"]) {
        let empty = Value::from("");
        let cost = crate::or(&s["usage"]["list_cost"]["amount"], &"0".into()).clone();
        // jq stops at the row whose cost it cannot read
        let Some(cost) = dollars(&cost) else {
            break;
        };
        let row = [
            cell(&s["id"]),
            cell(&s["status"]),
            cost,
            cell(crate::or(&s["title"], &empty)),
        ];
        crate::chat::out(&(safe(&row.join("  ")) + "\n"));
    }
    0
}

/// `agent tools`: the `--local-mcp` server's tools as custom tool
/// definitions, printed as jq prints them; no key, agent or environment,
/// since only the local server is asked. The server stops on the way out,
/// Ctrl-C during its handshake included (the script's EXIT trap).
fn tools(args: &AgentArgs) -> i32 {
    let Some(command) = args.local_mcp.as_deref() else {
        return crate::refuse("agent tools needs --local-mcp <command> (or ASK_CLAUDE_LOCAL_MCP)");
    };
    transport::catch_signals();
    let server = match LocalMcp::start(command) {
        Ok(server) => server,
        Err(refused) => return not_started(&refused),
    };
    let text = serde_json::to_string_pretty(&server.definitions()).unwrap_or_default();
    crate::chat::out(&(text.replace('\u{7f}', "\\u007f") + "\n"));
    0
}

/// The exit code after a `--local-mcp` server that did not start: 130 with
/// no message when a signal cut its handshake short (the script dies of
/// the signal, its EXIT trap stopping the server), else 2 after the
/// refusal. The server was stopped when the start gave up.
fn not_started(refused: &str) -> i32 {
    if transport::interrupted() {
        130
    } else {
        crate::refuse(refused)
    }
}

/// The session an `agent <command> <session>` names (`session_find`), or
/// the exit code after its refusal.
fn named(sessions: &Path, session: &str) -> Result<String, i32> {
    session::find(sessions, session).map_err(|refused| crate::refuse(&refused))
}

/// `agent budget`, `session_budget`: a new spend cap in whole cents, 0 to
/// remove it (for good, the API says), checked before the key; the cap the
/// API answers with, as `budget: $2.50` or `budget: none`. 1 after an API
/// error or an answer whose cap cannot be read.
fn budget(cfg: &config::Config, sessions: &Path, session: &str, cents: &str) -> i32 {
    let id = match named(sessions, session) {
        Ok(id) => id,
        Err(code) => return code,
    };
    if cents.is_empty() || !cents.bytes().all(|b| b.is_ascii_digit()) {
        return crate::refuse(&format!(
            "budget takes whole cents, 0 to remove the cap, got: {cents}"
        ));
    }
    let mut t = match connect(cfg) {
        Ok(t) => t,
        Err(code) => return code,
    };
    let body = if cents == "0" {
        r#"{"budget":null}"#.to_string()
    } else {
        crate::tojson(&serde_json::json!({
            "budget": {"type": "limit", "max_list_cost": {"amount": cents, "currency": "USD"}}
        }))
    };
    let resp = request(&mut *t, "POST", &format!("/sessions/{id}"), Some(&body));
    if let Some(err) = api_error(&resp) {
        eprintln!("ask-claude: API error: {err}");
        return 1;
    }
    // jq over an empty answer prints nothing and succeeds
    let Some(Ok(answer)) = serde_json::Deserializer::from_str(&resp)
        .into_iter::<Value>()
        .next()
    else {
        return 0;
    };
    let cap = if answer["budget"].is_null() {
        "none".to_string()
    } else {
        match dollars(&answer["budget"]["max_list_cost"]["amount"]) {
            Some(cap) => cap,
            None => return 1,
        }
    };
    crate::chat::out(&(safe(&format!("budget: {cap}")) + "\n"));
    0
}

/// `agent archive`, `session_archive`: archive the session (the API
/// refuses a running one) and forget its stub here.
fn archive(cfg: &config::Config, sessions: &Path, session: &str) -> i32 {
    let id = match named(sessions, session) {
        Ok(id) => id,
        Err(code) => return code,
    };
    let mut t = match connect(cfg) {
        Ok(t) => t,
        Err(code) => return code,
    };
    let resp = request(&mut *t, "POST", &format!("/sessions/{id}/archive"), None);
    if let Some(err) = api_error(&resp) {
        eprintln!("ask-claude: API error: {err}");
        return 1;
    }
    // `rm -f`: a session not started here has no stub to remove
    let _ = std::fs::remove_file(sessions.join(&id));
    crate::chat::out(&format!("archived {id}\n"));
    0
}

/// `agent trace`: the Console URL of the session, in the workspace
/// `ASK_CLAUDE_WORKSPACE` names (`default` when unset or empty); no key,
/// no request.
fn trace(sessions: &Path, session: &str) -> i32 {
    let id = match named(sessions, session) {
        Ok(id) => id,
        Err(code) => return code,
    };
    let workspace = std::env::var("ASK_CLAUDE_WORKSPACE")
        .ok()
        .filter(|w| !w.is_empty())
        .unwrap_or_else(|| "default".into());
    crate::chat::out(&format!(
        "https://platform.claude.com/workspaces/{workspace}/sessions/{id}\n"
    ));
    0
}

/// `agent files`, `session_files`: the key, the session, its file list
/// (uploads and what the agent wrote to /mnt/session/outputs); with no
/// names the list, else each named file downloaded into the current
/// directory, in order, the first refusal ending the run with 2.
fn files(
    cfg: &config::Config,
    sessions: &Path,
    session: &str,
    names: &[String],
    force: bool,
) -> i32 {
    let Some(api_key) = crate::need_key(&cfg.provider) else {
        return 2;
    };
    let id = match named(sessions, session) {
        Ok(id) => id,
        Err(code) => return code,
    };
    let mut t = match open(cfg, api_key) {
        Ok(t) => t,
        Err(refused) => return crate::refuse(&refused),
    };
    let page = request(&mut *t, "GET", &format!("/files?scope_id={id}"), None);
    if let Some(err) = api_error(&page) {
        eprintln!("ask-claude: API error: {err}");
        return 1;
    }
    let page = serde_json::Deserializer::from_str(&page)
        .into_iter::<Value>()
        .next()
        .and_then(Result::ok)
        .unwrap_or(Value::Null);
    if names.is_empty() {
        let Some(rows) = file_rows(&page) else {
            eprintln!("ask-claude: the session's file list is not in the shape the script reads");
            return 1;
        };
        crate::chat::out(&rows);
        return 0;
    }
    for name in names {
        if let Err(code) = download(&mut *t, &id, &page, name, force) {
            return code;
        }
    }
    0
}

/// One named file of the list page into the current directory: the name
/// checked (a name from the list, not a path), a file in the way refused
/// unless `--force` and regular, the bytes into a new temp file beside
/// it, then one rename over the name (CODING_STANDARDS.md, files and
/// state). `Err` is the exit code after the message.
fn download(
    t: &mut dyn Sessions,
    session: &str,
    page: &Value,
    name: &str,
    force: bool,
) -> Result<(), i32> {
    if name.is_empty() || name.contains('/') || name.starts_with(['.', '-']) {
        return Err(crate::refuse(&format!(
            "files takes names from `ask-claude agent files {session}`, not paths"
        )));
    }
    // jq's `last(.data[]? | select(.filename == $n)) | .id // empty`
    let id = each(&page["data"])
        .into_iter()
        .rev()
        .find(|f| f["filename"] == name)
        .map(|f| crate::or(&f["id"], &Value::Null))
        .filter(|id| !id.is_null())
        .map(crate::text)
        .filter(|id| !id.is_empty());
    let Some(file_id) = id else {
        return Err(crate::refuse(&format!(
            "the session has no file named {name}"
        )));
    };
    // --force replaces a file, never a link or a directory
    if let Ok(meta) = std::fs::symlink_metadata(name) {
        if !meta.is_file() {
            return Err(crate::refuse(&format!(
                "{name} exists here and is not a regular file; not overwriting it"
            )));
        }
        if !force {
            return Err(crate::refuse(&format!(
                "{name} exists here; --force overwrites it"
            )));
        }
    }
    let (tmp, mut file) =
        crate::history::fresh(Path::new(&format!("./.{name}."))).map_err(|_| {
            let here = std::env::current_dir().unwrap_or_default();
            crate::refuse(&format!(
                "cannot create a temporary file in {}",
                here.display()
            ))
        })?;
    let got = t
        .download(&file_id, name, &mut file)
        .and_then(|()| file.flush());
    drop(file);
    if let Err(e) = got {
        let _ = std::fs::remove_file(&tmp);
        crate::failed(&e);
        eprintln!("ask-claude: download of {name} failed");
        return Err(1);
    }
    if let Err(e) = std::fs::rename(&tmp, name) {
        let _ = std::fs::remove_file(&tmp);
        eprintln!("ask-claude: cannot write {name}: {e}");
        return Err(1);
    }
    let size = std::fs::metadata(name).map_or(0, |m| m.len());
    eprintln!("ask-claude: wrote {name} ({size} bytes)");
    Ok(())
}

/// The file list `session_files` prints: name, size and id, each cell
/// escaped as `@tsv` escapes it then through safe, the columns aligned as
/// `column -t` aligns them (each but the last padded to its widest cell,
/// counted in characters, two spaces between). None where its jq fails: a
/// page or a file that is not an object, a cell that is an array or an
/// object.
fn file_rows(page: &Value) -> Option<String> {
    let data = match page {
        Value::Object(o) => o.get("data").unwrap_or(&Value::Null),
        Value::Null => &Value::Null,
        _ => return None,
    };
    let mut rows = Vec::new();
    for file in each(data) {
        if !matches!(file, Value::Object(_) | Value::Null) {
            return None;
        }
        let row = ["filename", "size_bytes", "id"]
            .iter()
            .map(|k| tsv(&file[*k]).map(|cell| safe(&cell)))
            .collect::<Option<Vec<String>>>()?;
        rows.push(row);
    }
    let width = |i: usize| {
        rows.iter()
            .map(|r: &Vec<String>| r[i].chars().count())
            .max()
            .unwrap_or(0)
    };
    let widths = [width(0), width(1)];
    Some(
        rows.iter()
            .map(|r| {
                let pad = |i: usize| " ".repeat(widths[i] - r[i].chars().count() + 1);
                format!("{}{} {}{} {}\n", r[0], pad(0), r[1], pad(1), r[2])
            })
            .collect(),
    )
}

/// One cell of jq's `@tsv`: a string with backslash, tab, newline and
/// carriage return escaped; a number or a boolean as its JSON; null as
/// nothing; None for an array or an object.
fn tsv(v: &Value) -> Option<String> {
    Some(match v {
        Value::String(s) => s
            .replace('\\', "\\\\")
            .replace('\t', "\\t")
            .replace('\n', "\\n")
            .replace('\r', "\\r"),
        Value::Null => String::new(),
        Value::Number(_) | Value::Bool(_) => v.to_string(),
        _ => return None,
    })
}

/// What every request of an agent run needs, from the checks
/// `session_prereqs` runs first.
struct Agent<'a> {
    t: Box<dyn Sessions + Send>,
    gate: session::Gate,
    log: &'a event::Log,
    /// `$STATE/sessions`, the stubs `list` and `resume` read
    sessions: PathBuf,
    agent: String,
    environment: String,
    /// whole cents, "0" for none
    budget: String,
    /// the Files API id of the `-f` file, attached to every session this
    /// run creates, and its name; "" for none
    file_id: String,
    file_name: String,
    /// `--vault`, `--repo` with its token, `--memory`, checked
    vaults: Vec<String>,
    repo: String,
    github_token: String,
    memories: Vec<String>,
    /// the `--local-mcp` server that answers the custom tools, stopped
    /// when the run ends (the script's EXIT trap)
    local: Option<LocalMcp>,
}

impl<'a> Agent<'a> {
    /// `session_prereqs`, in its order, then the transport; `Err` is the
    /// exit code after the message. The resources (`--vault`, `--memory`,
    /// `--repo`) are checked first, before the ids.
    fn new(
        args: &AgentArgs,
        cli: &Cli,
        cfg: &config::Config,
        sessions: PathBuf,
        log: &'a event::Log,
    ) -> Result<Self, i32> {
        // the resources, before any request: the API's own checks come after
        if let Some(v) = session::words(&args.vault).find(|v| !v.starts_with("vlt_")) {
            return Err(crate::refuse(&format!(
                "--vault takes vault ids (vlt_...), got: {v}"
            )));
        }
        let memories: Vec<&str> = session::words(&args.memory).collect();
        if let Some(m) = memories
            .iter()
            .find(|m| !m.split(':').next().unwrap_or("").starts_with("memstore_"))
        {
            return Err(crate::refuse(&format!(
                "--memory takes memory store ids (memstore_...), with :ro for read-only, got: {m}"
            )));
        }
        if memories.len() > 8 {
            return Err(crate::refuse(&format!(
                "--memory: a session takes at most 8 memory stores, got {}",
                memories.len()
            )));
        }
        let repo = args.repo.clone().unwrap_or_default();
        let mut github_token = String::new();
        if !repo.is_empty() {
            if !session::repo_ok(&repo) {
                return Err(crate::refuse(&format!(
                    "--repo takes owner/name[@branch] or a https://github.com URL, got: {repo}"
                )));
            }
            // the token reaches the body from the environment, never an argument
            github_token = std::env::var("GITHUB_TOKEN").unwrap_or_default();
            if github_token.is_empty() {
                return Err(crate::refuse(&format!(
                    "--repo needs GITHUB_TOKEN in the environment (a token that can read {repo})"
                )));
            }
        }
        let Some(agent) = args.agent.clone() else {
            return Err(crate::refuse(
                "no agent id: --agent or ASK_CLAUDE_AGENT (the Console, Agents)",
            ));
        };
        let Some(environment) = args.environment.clone() else {
            return Err(crate::refuse(
                "no environment id: --environment or ASK_CLAUDE_ENVIRONMENT (the Console, Environments)",
            ));
        };
        let budget = &args.budget;
        if budget.is_empty() || !budget.bytes().all(|b| b.is_ascii_digit()) {
            return Err(crate::refuse(&format!(
                "--budget must be whole cents, 0 for none, got: {budget}"
            )));
        }
        let confirm = std::env::var("ASK_CLAUDE_CONFIRM").ok();
        let gate = session::Gate::new(confirm.as_deref()).map_err(|m| crate::refuse(&m))?;
        // `[ -r "$usage_file" ]`: readable, a directory included
        if let Some(file) = cli.file.as_deref()
            && std::fs::File::open(file).is_err()
        {
            return Err(crate::refuse(&format!("cannot read {file}")));
        }
        let api_key = crate::need_key(&cfg.provider).ok_or(2)?;
        let t = open(cfg, api_key).map_err(|m| crate::refuse(&m))?;
        // before the server starts, so Ctrl-C in its handshake still stops
        // it (the server has its own process group and outlives this one)
        transport::catch_signals();
        // last, so a bad flag or a missing key fails before a server starts
        let local = match args.local_mcp.as_deref() {
            Some(command) => Some(LocalMcp::start(command).map_err(|m| not_started(&m))?),
            None => None,
        };
        Ok(Self {
            t,
            gate,
            log,
            sessions,
            agent,
            environment,
            budget: budget.clone(),
            file_id: String::new(),
            file_name: String::new(),
            vaults: args.vault.clone(),
            repo,
            github_token,
            memories: args.memory.clone(),
            local,
        })
    }

    /// `file_upload`: the `-f` file to the Files API, its id kept for the
    /// sessions this run creates, mounted at /mnt/session/uploads/<name>;
    /// false after `upload failed` and the API's message.
    fn upload(&mut self, file: &str) -> bool {
        let name = Path::new(file)
            .file_name()
            .map_or_else(|| file.to_string(), |n| n.to_string_lossy().into_owned());
        let bytes = match std::fs::read(file) {
            Ok(bytes) => bytes,
            Err(e) => {
                eprintln!("ask-claude: upload failed: cannot read {file}: {e}");
                return false;
            }
        };
        let resp = self.t.upload(&name, &bytes).unwrap_or_else(|e| {
            crate::failed(&e);
            String::new()
        });
        match id_of(&resp).filter(|id| !id.is_empty()) {
            Some(id) => {
                self.file_id = id;
                self.file_name = name;
                true
            }
            None => {
                let err = api_error(&resp).unwrap_or_default();
                eprintln!("ask-claude: upload failed: {err}");
                false
            }
        }
    }

    /// `ma_call`: the response body, or after a request that got none, the
    /// transport's complaint on stderr (as curl's) and the body the script
    /// stands in for it.
    fn call(&mut self, method: &str, path: &str, body: Option<&str>) -> String {
        request(&mut *self.t, method, path, body)
    }

    /// `session_history`: the session's messages so far, from the API,
    /// as `you:` and `agent:` lines; None after the API error.
    fn history(&mut self, id: &str) -> Option<String> {
        let path = format!("/sessions/{id}/events?types[]=user.message&types[]=agent.message");
        let page = self.call("GET", &path, None);
        if let Some(err) = api_error(&page) {
            eprintln!("ask-claude: API error: {err}");
            return None;
        }
        Some(session::history(
            &serde_json::from_str(&page).unwrap_or_default(),
        ))
    }

    /// `session_loop`: one turn per line until `/quit`, `/exit` or the end
    /// of input. With no session yet the first line creates one, so
    /// quitting first leaves nothing; `/new` drops the session and the
    /// next line creates another; `/history` prints it. On the way out,
    /// the command that resumes it. 0, or 130 after a signal, with no
    /// epilogue (R6).
    fn chat(&mut self, mut id: Option<String>) -> i32 {
        use crate::chat::{Input, Read, out};
        eprintln!(
            "ask-claude: agent {}  (/new starts another session, /quit exits)",
            self.agent
        );
        let mut input = Input::new();
        loop {
            let line = match input.read() {
                Read::Line(line) => line,
                Read::End => break,
                Read::Interrupted => return 130,
            };
            match line.as_str() {
                "" => continue,
                "/quit" | "/exit" => break,
                "/history" => {
                    if let Some(text) = id.clone().and_then(|id| self.history(&id)) {
                        out(&text);
                    }
                    continue;
                }
                "/new" => {
                    id = None;
                    eprintln!("new session on the next line");
                    continue;
                }
                _ => {}
            }
            let rc = match id.clone() {
                Some(id) => {
                    let events = user_message(&line);
                    let start = Start::Send {
                        session: &id,
                        events: &events,
                    };
                    exit_code(&self.turn(start).stop)
                }
                None => {
                    let outcome = self.create(&line);
                    // a create that failed was said; the next line tries again
                    let Some(new) = outcome.session else {
                        continue;
                    };
                    let rc = exit_code(&outcome.stop);
                    if rc == 0 {
                        self.remember(&new);
                    }
                    id = Some(new);
                    rc
                }
            };
            if rc == 130 {
                return 130;
            }
            out("\n");
        }
        if let Some(id) = id {
            eprintln!("resume with: ask-claude agent resume {id}");
        }
        0
    }

    /// The one shot: a new session whose first event is the prompt, one
    /// turn, and the session remembered when the turn went well.
    fn one_shot(&mut self, prompt: &str) -> i32 {
        let outcome = self.create(prompt);
        let Some(id) = outcome.session else {
            // a signal during the create: there is no session to stop
            return if transport::interrupted() { 130 } else { 1 };
        };
        let rc = exit_code(&outcome.stop);
        if rc == 0 {
            self.remember(&id);
        }
        rc
    }

    /// `session_create`, then its turn: a new session whose first event
    /// is the prompt, read to the turn's end. No session in the outcome
    /// after the API refused the create.
    fn create(&mut self, prompt: &str) -> Outcome {
        let body = session::create_body(&session::CreateArgs {
            agent: self.agent.clone(),
            environment: self.environment.clone(),
            budget: self.budget.clone(),
            prompt: prompt.to_string(),
            file_id: self.file_id.clone(),
            file_name: self.file_name.clone(),
            vaults: self.vaults.clone(),
            repo: self.repo.clone(),
            github_token: self.github_token.clone(),
            memories: self.memories.clone(),
            ..Default::default()
        });
        self.turn(Start::Create {
            body: &crate::tojson(&body),
        })
    }

    /// `session_remember`; a stub that cannot be written is said, and the
    /// run goes on.
    fn remember(&self, id: &str) {
        if let Err(e) = session::remember(&self.sessions, id, &self.agent, &self.environment) {
            eprintln!("ask-claude: cannot remember {id}: {e}");
        }
    }

    /// `session_turn`: one turn ([`turn::Turn::run`]) with the reply on
    /// stdout, what the turn says about itself on stderr, and whatever the
    /// session waits on answered through the confirmation gate.
    fn turn(&mut self, start: Start<'_>) -> Outcome {
        Turn {
            sessions: &mut *self.t,
            out: &mut std::io::stdout(),
            err: &mut std::io::stderr(),
            log: self.log,
            hooks: &mut Attended {
                gate: &mut self.gate,
                local: self.local.as_mut(),
            },
        }
        .run(start)
    }
}

/// The hooks of a run with a user: what the session waits on is answered.
struct Attended<'a> {
    gate: &'a mut session::Gate,
    /// the `--local-mcp` server, when there is one
    local: Option<&'a mut LocalMcp>,
}

impl Hooks for Attended<'_> {
    /// `session_answer`: the events that answer what `fold` waits on,
    /// through the confirmation gate, which asks on the terminal when
    /// stdin is one (`session_tty`) and `/dev/tty` can be read; a custom
    /// tool call the gate allows runs on the `--local-mcp` server, since
    /// it runs on this machine (KTD9).
    fn answer(&mut self, fold: &Value, err: &mut dyn Write) -> Option<Value> {
        use std::io::IsTerminal;
        let tty = std::io::stdin().is_terminal() && std::fs::File::open("/dev/tty").is_ok();
        Some(session::answer(
            fold,
            self.gate,
            tty,
            self.local
                .as_deref_mut()
                .map(|l| l as &mut dyn session::LocalTools),
            &mut ask_tty,
            err,
        ))
    }
}

/// What `session_turn` returned for a turn that stopped this way: 0 when
/// the session is idle, 1 on a session error, a terminated session, no
/// response, or a request the API refused; 130 after a signal. A stream
/// that ended before the session went idle is 0, as the empty stop reason
/// it folds to always was.
fn exit_code(stop: &Stop) -> i32 {
    match stop {
        Stop::EndTurn | Stop::BudgetReached | Stop::StreamEnded | Stop::Other(_) => 0,
        Stop::Interrupted => 130,
        Stop::NeedsAction
        | Stop::Terminated
        | Stop::SessionError { .. }
        | Stop::Refused { .. }
        | Stop::NoResponse(_)
        | Stop::Unparsable
        | Stop::Unanswerable
        | Stop::ToolRounds => 1,
    }
}

/// `read -r -p <prompt> </dev/tty 2>/dev/tty` in `session_confirm`: the
/// prompt on the terminal, then one line from it, its newline dropped.
/// The prompt goes to `/dev/tty`, not stderr: the answer is read there,
/// so the name and input it approves must be shown there, even when
/// stderr is a file (security-audit run 4, lead 4). What was typed before
/// the prompt is discarded first: it was typed by someone who had not seen
/// this call, so it is no answer to it (lead 5). The read is on a thread,
/// one byte at a time so it takes no more than the line, and the main
/// thread looks at the interrupt flag while it waits (KTD3); None after a
/// signal, or when the terminal cannot be opened, written or read, which
/// the gate takes as no.
fn ask_tty(prompt: &str) -> Option<String> {
    use std::io::Read;
    let mut tty = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .ok()?;
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: tcflush(3) on the descriptor `tty` holds open; it only
        // drops queued input. A failure leaves the queue as it was, and
        // the prompt is still asked: the flush narrows what can answer,
        // it is not what makes the gate ask
        unsafe { libc::tcflush(tty.as_raw_fd(), libc::TCIFLUSH) };
    }
    tty.write_all(prompt.as_bytes()).ok()?;
    tty.flush().ok()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut line = Vec::new();
        let mut byte = [0u8; 1];
        while let Ok(1) = tty.read(&mut byte) {
            if byte[0] == b'\n' {
                break;
            }
            line.push(byte[0]);
        }
        let _ = tx.send(String::from_utf8_lossy(&line).into_owned());
    });
    loop {
        if transport::interrupted() {
            return None;
        }
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(line) => return Some(line),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return None,
        }
    }
}

/// The events of a line typed in a session chat.
fn user_message(line: &str) -> String {
    crate::tojson(&serde_json::json!({
        "events": [{"type": "user.message", "content": [{"type": "text", "text": line}]}]
    }))
}

/// `ma_call`: the response body, or after a request that got none, the
/// transport's complaint on stderr (as curl's) and the body the script
/// stands in for it.
fn request(t: &mut dyn Sessions, method: &str, path: &str, body: Option<&str>) -> String {
    turn::request(t, &mut std::io::stderr(), method, path, body)
}

/// The key (`need_key`), then the transport, for the commands that run no
/// session turn; `Err` is the exit code after the message.
fn connect(cfg: &config::Config) -> Result<Box<dyn Sessions + Send>, i32> {
    let api_key = crate::need_key(&cfg.provider).ok_or(2)?;
    open(cfg, api_key).map_err(|refused| crate::refuse(&refused))
}

/// The sessions transport: the API or `ASK_CLAUDE_REPLAY`, inside the
/// request log; `Err` is a request log that is not private.
fn open(cfg: &config::Config, api_key: String) -> Result<Box<dyn Sessions + Send>, String> {
    let inner: Box<dyn Sessions + Send> = match sessions::replay_path() {
        Some(path) => Box::new(sessions::Replay::new(path)),
        None => Box::new(sessions::Http::new(cfg.provider.base_url(), api_key)),
    };
    let log = std::env::var_os("ASK_CLAUDE_REQUEST_LOG")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    Ok(Box::new(sessions::Logged::new(inner, log)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_error_reads_the_message_or_says_unreadable() {
        assert_eq!(api_error(""), None);
        assert_eq!(api_error("{}"), None);
        assert_eq!(api_error("null"), None);
        assert_eq!(api_error(r#"{"error":null}"#), None);
        assert_eq!(api_error(r#"{"error":{"type":"x"}}"#), None);
        assert_eq!(
            api_error(r#"{"error":{"message":"is archived"}}"#).as_deref(),
            Some("is archived")
        );
        assert_eq!(
            api_error("Bad Gateway").as_deref(),
            Some("unreadable response")
        );
        assert_eq!(api_error("[]").as_deref(), Some("unreadable response"));
        assert_eq!(
            api_error(r#"{"error":{"message":"a\u001b[2Jb"}}"#).as_deref(),
            Some("a[2Jb")
        );
        // each as the script's `$(api_error ...)` reads it, checked against it
        assert_eq!(api_error(r#"{"error":{"message":false}}"#), None);
        assert_eq!(api_error(r#"{"error":{"message":""}}"#), None);
        assert_eq!(
            api_error(r#"{"error":{"message":"a\n"}}"#).as_deref(),
            Some("a")
        );
        assert_eq!(
            api_error(r#"{"error":{"message":"a"}}{"error":{"message":"b"}}"#).as_deref(),
            Some("a\nb")
        );
        assert_eq!(
            api_error(r#"{"error":{"message":"a"}}{"error":{"message":""}}"#).as_deref(),
            Some("a")
        );
        assert_eq!(
            api_error(r#"{"error":{"message":"a"}} x"#).as_deref(),
            Some("a\nunreadable response")
        );
    }
}
