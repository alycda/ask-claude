//! One session turn as a library function (the fleet plan, U1): the
//! recorded session streams through `turn::Turn::run`, offline. The
//! transport is the replay seam the bats suite drives, inside the request
//! log, so each test reads what was printed, what was sent and how the
//! turn stopped.
//!
//! The streams and their `.stream.txt` goldens are the ones `agent` is
//! held to. Where a case has no recorded stream (one cut before idle, a
//! refused create, the round cap), the test derives it from a recorded
//! one in a temporary directory; nothing is added under
//! `tests/fixtures/`.
//!
//! Not here: a turn stopped by a signal. The flag a signal sets is the
//! process's, so setting it would stop the tests beside this one.
//! `tests/agent.rs` covers Ctrl-C through the binary.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use ask_claude::transport::sessions::{Logged, Replay};
use ask_claude::turn::{Hooks, Outcome, Start, Stop, Turn, Unattended};
use ask_claude::{event, session, sse};

const SESSION: &str = "sesn_FIXTURE01";

/// A create body as `session::create_body` shapes one. The replay
/// transport answers any create the same way, so only its place in the
/// request log matters.
const CREATE: &str = r#"{"agent":"agent_FIXTURE","environment_id":"env_FIXTURE","initial_events":[{"type":"user.message","content":[{"type":"text","text":"ping"}]}]}"#;

/// The events of a line typed in a session chat.
const AGAIN: &str =
    r#"{"events":[{"type":"user.message","content":[{"type":"text","text":"again"}]}]}"#;

const INTERRUPT: &str = r#"{"events":[{"type":"user.interrupt"}]}"#;

/// `agent`'s cap on custom tool rounds (`ROUNDS` in `agent.rs`).
const ROUNDS: usize = 8;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/fixtures/sessions")
}

fn read(rel: &str) -> String {
    let p = fixtures().join(rel);
    fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn value(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or_else(|e| panic!("{e}: {text}"))
}

/// How a test's hooks answer a session that waits.
enum Answer {
    /// not at all: the trait's default
    Leave,
    /// as `agent` does with no terminal and no `--local-mcp`, under this
    /// `ASK_CLAUDE_CONFIRM`
    Gate(Option<&'static str>),
}

/// Hooks that record what they are told.
struct Probe {
    answer: Answer,
    gate: session::Gate,
    sent: Vec<String>,
    seen: Vec<u64>,
}

impl Probe {
    fn new(answer: Answer) -> Self {
        let policy = match answer {
            Answer::Gate(policy) => policy,
            Answer::Leave => None,
        };
        Self {
            answer,
            gate: session::Gate::new(policy).unwrap(),
            sent: Vec::new(),
            seen: Vec::new(),
        }
    }
}

impl Hooks for Probe {
    fn sent(&mut self, session: &str) {
        self.sent.push(session.to_string());
    }

    fn event(&mut self, seen: u64) {
        self.seen.push(seen);
    }

    fn answer(&mut self, fold: &Value, err: &mut dyn Write) -> Option<Value> {
        match self.answer {
            Answer::Leave => None,
            Answer::Gate(_) => Some(session::answer(
                fold,
                &mut self.gate,
                false,
                None,
                &mut |_| None,
                err,
            )),
        }
    }
}

/// Everything one turn left behind.
struct Ran {
    outcome: Outcome,
    out: String,
    err: String,
    /// the request log, one body per request, in order
    requests: Vec<Value>,
    /// the event log's lines
    logged: Vec<Value>,
    sent: Vec<String>,
    seen: Vec<u64>,
}

fn json_lines(path: &Path) -> Vec<Value> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(value)
        .collect()
}

/// One turn on the replay at `replay` (a stream file, or a directory of
/// `<n>.sse` and canned pages) with `hooks`.
fn run_with(replay: &Path, start: Start<'_>, hooks: &mut dyn Hooks) -> Ran {
    let tmp = tempfile::tempdir().unwrap();
    let requests = tmp.path().join("requests.jsonl");
    let log = event::Log::new(tmp.path(), "https://api.anthropic.com");
    let mut sessions = Logged::new(
        Box::new(Replay::new(replay.to_path_buf())),
        Some(requests.clone()),
    )
    .unwrap();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let outcome = Turn {
        sessions: &mut sessions,
        out: &mut out,
        err: &mut err,
        log: &log,
        hooks,
    }
    .run(start);
    Ran {
        outcome,
        out: String::from_utf8(out).unwrap(),
        err: String::from_utf8(err).unwrap(),
        requests: json_lines(&requests),
        logged: json_lines(&tmp.path().join("events.jsonl")),
        sent: Vec::new(),
        seen: Vec::new(),
    }
}

/// [`run_with`] on a recorded fixture, with a [`Probe`] that answers as
/// `answer` says.
fn run_at(replay: &Path, start: Start<'_>, answer: Answer) -> Ran {
    let mut probe = Probe::new(answer);
    let mut ran = run_with(replay, start, &mut probe);
    ran.sent = probe.sent;
    ran.seen = probe.seen;
    ran
}

fn run(fixture: &str, start: Start<'_>, answer: Answer) -> Ran {
    run_at(&fixtures().join(fixture), start, answer)
}

/// A new session whose create carries the prompt, as the one shot starts.
fn create() -> Start<'static> {
    Start::Create { body: CREATE }
}

/// A replay directory of this test's own: `files` by name and contents.
fn replay_dir(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (name, contents) in files {
        fs::write(dir.path().join(name), contents).unwrap();
    }
    dir
}

/// `text.sse` without its last event, the idle that ends the turn.
fn text_cut_before_idle() -> String {
    let text = read("text.sse");
    let body = text.trim_end_matches('\n');
    let cut = body.rfind("\n\n").expect("more than one event") + 2;
    let (kept, dropped) = body.split_at(cut);
    assert!(dropped.contains("session.status_idle"), "{dropped}");
    assert!(!kept.contains("session.status_idle"));
    kept.to_string()
}

// ---- the recorded streams: what is printed, and how the turn stopped

#[test]
fn a_text_turn_ends_and_prints_its_golden() {
    let ran = run("text.sse", create(), Answer::Leave);
    assert_eq!(ran.outcome.stop, Stop::EndTurn);
    assert_eq!(ran.outcome.session.as_deref(), Some(SESSION));
    assert_eq!(ran.out, read("text.stream.txt"));
}

#[test]
fn a_budget_stop_is_its_own_outcome_and_still_prints_the_reply() {
    let ran = run("budget.sse", create(), Answer::Leave);
    assert_eq!(ran.outcome.stop, Stop::BudgetReached);
    assert_eq!(ran.out, read("budget.stream.txt"));
}

#[test]
fn a_session_error_carries_its_type_and_message() {
    let ran = run("error.sse", create(), Answer::Leave);
    match &ran.outcome.stop {
        Stop::SessionError { kind, message } => {
            assert_eq!(kind, "api_error");
            assert!(message.contains("the environment could not be started"));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(ran.outcome.session.as_deref(), Some(SESSION));
    assert_eq!(ran.out, read("error.stream.txt"));
}

#[test]
fn a_terminated_session_without_an_error_is_terminated() {
    let ran = run("terminated", create(), Answer::Leave);
    assert_eq!(ran.outcome.stop, Stop::Terminated);
}

#[test]
fn a_stream_that_is_not_sse_is_no_response_with_what_it_said() {
    let ran = run("not-sse", create(), Answer::Leave);
    match &ran.outcome.stop {
        Stop::NoResponse(said) => assert!(said.contains("invalid x-api-key"), "{said}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(ran.out, "");
}

#[test]
fn a_stream_that_ends_before_idle_is_not_an_ended_turn() {
    let dir = replay_dir(&[("1.sse", &text_cut_before_idle())]);
    let ran = run_at(dir.path(), create(), Answer::Leave);
    assert_eq!(ran.outcome.stop, Stop::StreamEnded);
    assert_eq!(ran.outcome.session.as_deref(), Some(SESSION));
}

#[test]
fn an_event_that_is_not_json_is_unparsable() {
    let dir = replay_dir(&[("1.sse", ": connected\n\ndata: {not json\n\n")]);
    let ran = run_at(dir.path(), create(), Answer::Leave);
    assert_eq!(ran.outcome.stop, Stop::Unparsable);
}

// ---- what starts the turn, and what reaches the API

#[test]
fn a_create_is_the_one_request_and_is_reported_sent_once() {
    let ran = run("text.sse", create(), Answer::Leave);
    assert_eq!(ran.requests, [value(CREATE)]);
    assert_eq!(ran.sent, [SESSION]);
}

#[test]
fn a_send_posts_its_events_and_is_reported_sent_once() {
    let start = Start::Send {
        session: SESSION,
        events: AGAIN,
    };
    let ran = run("text.sse", start, Answer::Leave);
    assert_eq!(ran.outcome.stop, Stop::EndTurn);
    assert_eq!(ran.outcome.session.as_deref(), Some(SESSION));
    assert_eq!(ran.requests, [value(AGAIN)]);
    assert_eq!(ran.sent, [SESSION]);
    assert_eq!(ran.out, read("text.stream.txt"));
}

#[test]
fn an_attach_sends_nothing_and_reads_the_turn_to_its_end() {
    let ran = run(
        "text.sse",
        Start::Attach { session: SESSION },
        Answer::Leave,
    );
    assert_eq!(ran.outcome.stop, Stop::EndTurn);
    assert_eq!(ran.outcome.session.as_deref(), Some(SESSION));
    assert_eq!(ran.requests, [] as [Value; 0]);
    assert_eq!(ran.sent, [] as [&str; 0]);
    assert_eq!(ran.out, read("text.stream.txt"));
}

#[test]
fn refused_events_are_refused_with_the_apis_type_and_message() {
    let start = Start::Send {
        session: SESSION,
        events: AGAIN,
    };
    let ran = run("events-refused", start, Answer::Leave);
    match &ran.outcome.stop {
        Stop::Refused { kind, message } => {
            assert_eq!(kind, "invalid_request_error");
            assert!(message.contains("is archived"), "{message}");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(ran.sent, [] as [&str; 0]);
    assert_eq!(ran.out, "");
}

#[test]
fn a_refused_create_has_no_session_and_reads_no_stream() {
    let refusal =
        r#"{"type":"error","error":{"type":"not_found_error","message":"agent not found"}}"#;
    let dir = replay_dir(&[("create.json", refusal), ("1.sse", &read("text.sse"))]);
    let ran = run_at(dir.path(), create(), Answer::Leave);
    match &ran.outcome.stop {
        Stop::Refused { kind, message } => {
            assert_eq!(kind, "not_found_error");
            assert!(message.contains("agent not found"), "{message}");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(ran.outcome.session, None);
    assert_eq!(ran.outcome.events_seen, 0);
    assert_eq!(ran.sent, [] as [&str; 0]);
    assert_eq!(ran.out, "");
}

/// The id names files and goes into URLs (CODING_STANDARDS, "API ids are
/// validated before they name a file").
#[test]
fn a_created_id_that_is_not_an_id_is_refused_before_it_is_used() {
    let dir = replay_dir(&[
        ("create.json", r#"{"id":"sesn_../../x"}"#),
        ("1.sse", &read("text.sse")),
    ]);
    let ran = run_at(dir.path(), create(), Answer::Leave);
    assert!(
        matches!(ran.outcome.stop, Stop::Refused { .. }),
        "{:?}",
        ran.outcome.stop
    );
    assert_eq!(ran.outcome.session, None);
    assert_eq!(ran.sent, [] as [&str; 0]);
    assert_eq!(ran.out, "");
}

// ---- a session that waits

#[test]
fn an_unanswered_confirmation_is_left_open_with_nothing_sent() {
    let dir = fixtures().join("confirm");
    let ran = run_with(&dir, create(), &mut Unattended);
    assert_eq!(ran.outcome.stop, Stop::NeedsAction);
    assert_eq!(ran.outcome.session.as_deref(), Some(SESSION));
    assert_eq!(ran.out, read("confirm/1.stream.txt"));
    // no confirmation, and no interrupt either: the question stays open
    assert_eq!(ran.requests, [value(CREATE)]);
}

#[test]
fn an_allowed_confirmation_is_sent_and_the_turn_goes_on() {
    let ran = run("confirm", create(), Answer::Gate(Some("allow")));
    assert_eq!(ran.outcome.stop, Stop::EndTurn);
    assert_eq!(
        ran.requests,
        [
            value(CREATE),
            json!({"events": [{"type": "user.tool_confirmation",
                "tool_use_id": "sevt_FIXTURE04", "result": "allow"}]}),
        ]
    );
    assert_eq!(
        ran.out,
        read("confirm/1.stream.txt") + &read("confirm/2.stream.txt")
    );
    // the answer is not what starts the turn
    assert_eq!(ran.sent, [SESSION]);
}

#[test]
fn what_the_answering_says_goes_to_the_turns_err() {
    let ran = run("confirm", create(), Answer::Gate(None));
    assert_eq!(ran.outcome.stop, Stop::EndTurn);
    assert_eq!(ran.requests.len(), 2);
    assert_eq!(ran.requests[1]["events"][0]["result"], "deny");
    assert!(ran.err.contains("denied bash"), "{}", ran.err);
}

#[test]
fn custom_tool_rounds_are_answered_until_the_turn_ends() {
    let ran = run("custom-tool", create(), Answer::Gate(None));
    assert_eq!(ran.outcome.stop, Stop::EndTurn);
    assert_eq!(ran.requests.len(), 3);
    for (request, id) in ran.requests[1..]
        .iter()
        .zip(["sevt_FIXTURE04", "sevt_FIXTURE13"])
    {
        let result = &request["events"][0];
        assert_eq!(result["type"], "user.custom_tool_result");
        assert_eq!(result["custom_tool_use_id"], id);
        assert_eq!(result["is_error"], true);
    }
    assert_eq!(
        ran.out,
        read("custom-tool/1.stream.txt")
            + &read("custom-tool/2.stream.txt")
            + &read("custom-tool/3.stream.txt")
    );
}

#[test]
fn custom_tool_rounds_stop_at_the_cap_with_an_interrupt() {
    let round = read("custom-tool/1.sse");
    let names: Vec<String> = (1..=ROUNDS + 1).map(|n| format!("{n}.sse")).collect();
    let files: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), round.as_str())).collect();
    let dir = replay_dir(&files);
    let ran = run_at(dir.path(), create(), Answer::Gate(None));
    assert_eq!(ran.outcome.stop, Stop::ToolRounds);
    // the create, an answer per round up to the cap, then the interrupt
    assert_eq!(ran.requests.len(), 1 + ROUNDS + 1);
    assert_eq!(ran.requests.last(), Some(&value(INTERRUPT)));
}

#[test]
fn a_wait_this_version_cannot_answer_is_interrupted() {
    let ran = run("waiting-unknown", create(), Answer::Gate(Some("allow")));
    assert_eq!(ran.outcome.stop, Stop::Unanswerable);
    assert_eq!(ran.requests, [value(CREATE), value(INTERRUPT)]);
}

// ---- what the turn reports

#[test]
fn every_event_is_counted_as_it_is_read() {
    let events = sse::data_lines(&read("text.sse")).len() as u64;
    assert!(events > 0);
    let ran = run("text.sse", create(), Answer::Leave);
    assert_eq!(ran.outcome.events_seen, events);
    assert_eq!(ran.seen, (1..=events).collect::<Vec<_>>());
}

#[test]
fn the_events_of_every_round_are_counted() {
    let events: usize = ["confirm/1.sse", "confirm/2.sse"]
        .iter()
        .map(|f| sse::data_lines(&read(f)).len())
        .sum();
    let ran = run("confirm", create(), Answer::Gate(Some("allow")));
    assert_eq!(ran.outcome.events_seen, events as u64);
}

#[test]
fn spend_is_the_sessions_cost_in_cents() {
    assert_eq!(
        run("text.sse", create(), Answer::Leave).outcome.spent_cents,
        0
    );

    let free = r#""list_cost":{"amount":"0","#;
    let text = read("text.sse");
    assert!(text.contains(free));
    let spent = text.replace(free, r#""list_cost":{"amount":"37","#);
    // the derived stream says 37 to the fold `agent` prints from
    let events: Vec<Value> = sse::data_lines(&spent).into_iter().map(value).collect();
    assert_eq!(session::fold(&events)["usage"]["list_cost"], "37");

    let dir = replay_dir(&[("1.sse", &spent)]);
    let ran = run_at(dir.path(), create(), Answer::Leave);
    assert_eq!(ran.outcome.stop, Stop::EndTurn);
    assert_eq!(ran.outcome.spent_cents, 37);
}

#[test]
fn the_usage_line_goes_to_err_not_out() {
    let ran = run("text.sse", create(), Answer::Leave);
    let line = format!("[{SESSION} in=4 out=4 cache_read=0 cache_write=4311 cost=$0.00 ");
    assert!(ran.err.contains(&line), "{}", ran.err);
    assert!(!ran.out.contains(SESSION), "{}", ran.out);
}

/// Needs `ASK_CLAUDE_EVENTS` unset, as every test of the event log does.
#[test]
fn a_turn_is_one_line_in_the_event_log_with_none_of_its_text() {
    let ran = run("text.sse", create(), Answer::Leave);
    assert_eq!(ran.logged.len(), 1, "{:?}", ran.logged);
    assert_eq!(ran.logged[0]["kind"], "session");
    assert_eq!(ran.logged[0]["chat"], SESSION);
    assert!(!ran.logged[0].to_string().contains("pong"));
}
