//! One turn of one Managed Agents session, as a function: what starts it
//! goes out, the stream is read to the turn's end, and the result is a
//! typed [`Outcome`] instead of an exit code. `agent` runs it with stdout
//! and stderr; a caller with no terminal (docs/plans, the fleet plan, U1)
//! runs it with files and decides from [`Stop`] what happens next.
//!
//! This is `session_turn` in `agent.rs` with its writers and its exits
//! made arguments and values. What it prints, sends and records is that
//! function's, byte for byte.

use std::io::Write;

use serde_json::Value;

use crate::event;
use crate::transport::sessions::Sessions;

/// What starts the turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Start<'a> {
    /// POST `/sessions` with this body, whose `initial_events` carry the
    /// message; the turn is then read from the new session.
    Create { body: &'a str },
    /// POST this `{"events": [...]}` body to a session, once its stream
    /// is connected.
    Send { session: &'a str, events: &'a str },
    /// Send nothing: an earlier process already sent what starts this
    /// turn. Open the session's stream and read to the turn's end.
    Attach { session: &'a str },
}

/// How the turn ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    /// idle, the agent's turn over
    EndTurn,
    /// idle on `requires_action`, and [`Hooks::answer`] gave no answer:
    /// the question is still open and nothing was sent about it
    NeedsAction,
    /// idle, the session's budget reached
    BudgetReached,
    /// the session was terminated, with no error of its own
    Terminated,
    /// a `session.error`: its type and its message, through safe
    SessionError { kind: String, message: String },
    /// the API refused the create or the events (or gave no response to
    /// them): the error's type as the event log names it, and its message
    Refused { kind: String, message: String },
    /// the stream was not an event stream: the start of what it said
    NoResponse(String),
    /// the stream ended before the session went idle or was terminated
    StreamEnded,
    /// an event on the stream was not JSON
    Unparsable,
    /// `requires_action` on something this version cannot answer; the
    /// session was sent `user.interrupt`
    Unanswerable,
    /// the cap on custom tool rounds; the session was sent
    /// `user.interrupt`
    ToolRounds,
    /// a signal; the session was sent `user.interrupt`
    Interrupted,
    /// idle for a reason this version does not name, through safe
    Other(String),
}

/// What a turn did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    /// the session the turn ran on; None only when a create was refused
    pub session: Option<String>,
    pub stop: Stop,
    /// the session's cost so far in whole cents, as its last usage says;
    /// 0 when the turn read none
    pub spent_cents: u64,
    /// events read from the stream, over every round of the turn
    pub events_seen: u64,
}

/// What the caller is told and asked while a turn runs. Every method has
/// a default, and the defaults are an unattended caller's: told nothing,
/// answers nothing.
pub trait Hooks {
    /// The API accepted what starts the turn: the create, or the events
    /// of a [`Start::Send`]. Called once, with the session's id; never
    /// for [`Start::Attach`], and never for an answer sent later in the
    /// turn. A caller that must not send twice records it here.
    fn sent(&mut self, _session: &str) {}

    /// An event was read; `seen` counts them from 1.
    fn event(&mut self, _seen: u64) {}

    /// The session waits on `fold`'s asks and custom tool calls. The
    /// `{"events": [...]}` that answers them (`session::answer` builds
    /// one), or None to leave the session waiting and end the turn with
    /// [`Stop::NeedsAction`]. What the answering says goes to `err`.
    fn answer(&mut self, _fold: &Value, _err: &mut dyn Write) -> Option<Value> {
        None
    }
}

/// The hooks of a caller that wants none of them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Unattended;

impl Hooks for Unattended {}

/// One turn's surroundings: where its requests go, where its output
/// goes, and who is asked.
pub struct Turn<'a> {
    pub sessions: &'a mut dyn Sessions,
    /// the reply as it arrives, each event through the session printer
    pub out: &'a mut dyn Write,
    /// what the turn says about itself: errors, the usage line
    pub err: &'a mut dyn Write,
    /// one line per turn, whatever the outcome
    pub log: &'a event::Log,
    pub hooks: &'a mut dyn Hooks,
}

use crate::stream::safe;
use crate::transport::{self, Next};
use crate::{session, text};
use std::time::{Duration, Instant};

const ROUNDS: u64 = 8;
const CONNECT: Duration = Duration::from_secs(10);
const NO_RESPONSE: &str =
    r#"{"error":{"type":"no_response","message":"no response (curl failed or timed out)"}}"#;

struct Io<'a> {
    out: &'a mut dyn Write,
    hooks: &'a mut dyn Hooks,
    seen: &'a mut u64,
}

fn request(t: &mut dyn Sessions, method: &str, path: &str, body: Option<&str>) -> String {
    t.call(method, path, body)
        .unwrap_or_else(|_| NO_RESPONSE.to_string())
}

fn cents(fold: &Value) -> u64 {
    match &fold["usage"]["list_cost"] {
        Value::String(s) => s.parse::<f64>().map(|n| n.round() as u64).unwrap_or(0),
        Value::Number(n) => n.as_f64().map(|n| n.round() as u64).unwrap_or(0),
        _ => 0,
    }
}

impl Turn<'_> {
    pub fn run(self, start: Start<'_>) -> Outcome {
        let Turn {
            sessions,
            out,
            err,
            log,
            hooks,
        } = self;
        let t0 = Instant::now();
        let null = Value::Null;
        let mut seen = 0u64;
        let rec = |input: &Value, round: u64, error: &str, chat: &str| {
            log.record(
                "session",
                input,
                round,
                t0.elapsed().as_secs(),
                error,
                chat,
                &Value::Null,
            )
        };
        let mut opening = false;
        let (id, mut events) = match start {
            Start::Create { body } => {
                let resp = request(sessions, "POST", "/sessions", Some(body));
                let refused = |kind: String, message: String| Outcome {
                    session: None,
                    stop: Stop::Refused { kind, message },
                    spent_cents: 0,
                    events_seen: 0,
                };
                let Some(id) = id_of(&resp) else {
                    let message =
                        crate::api_error(&resp).unwrap_or_else(|| "unreadable response".into());
                    let _ = writeln!(err, "ask-claude: API error: {message}");
                    let kind = crate::error_kind(&resp);
                    rec(&null, 0, &kind, "");
                    return refused(kind, message);
                };
                if !session::id_ok(&id) {
                    let message =
                        "the session id is not one (sesn_ and letters, digits, _ or -)".to_string();
                    let _ = writeln!(err, "ask-claude: API error: {message}");
                    rec(&null, 0, "unreadable", "");
                    return refused("unreadable".into(), message);
                }
                hooks.sent(&id);
                (id, None)
            }
            Start::Send { session, events } => {
                opening = true;
                (session.to_string(), Some(events.to_string()))
            }
            Start::Attach { session } => (session.to_string(), None),
        };
        let id = id.as_str();
        let mut rounds: u64 = 0;
        let done = |stop: Stop, fold: &Value, seen: u64| Outcome {
            session: Some(id.to_string()),
            stop,
            spent_cents: cents(fold),
            events_seen: seen,
        };
        let fold = loop {
            let mut got = Streamed::default();
            let lines = match sessions.stream(id) {
                Ok(reply) => Some(transport::lines(Box::new(ToTurnEnd::new(reply)))),
                Err(e) => {
                    got.failure = e.to_string();
                    None
                }
            };
            let mut interrupted = {
                let mut io = Io {
                    out: &mut *out,
                    hooks: &mut *hooks,
                    seen: &mut seen,
                };
                lines.as_ref().is_some_and(|l| got.connect(l, &mut io))
            };
            if !interrupted && let Some(body) = events.take() {
                let resp = request(
                    sessions,
                    "POST",
                    &format!("/sessions/{id}/events"),
                    Some(&body),
                );
                if let Some(message) = crate::api_error(&resp) {
                    let _ = writeln!(err, "ask-claude: API error: {message}");
                    let kind = crate::error_kind(&resp);
                    rec(&null, rounds, &kind, id);
                    return done(Stop::Refused { kind, message }, &null, seen);
                }
                if opening {
                    opening = false;
                    hooks.sent(id);
                }
            }
            if !interrupted && let Some(lines) = &lines {
                let mut io = Io {
                    out: &mut *out,
                    hooks: &mut *hooks,
                    seen: &mut seen,
                };
                interrupted = got.read(lines, &mut io);
            }
            if interrupted || transport::interrupted() {
                let _ = writeln!(err, "[interrupted: sending user.interrupt]");
                rec(&null, rounds, "interrupted", id);
                request(
                    sessions,
                    "POST",
                    &format!("/sessions/{id}/events"),
                    Some(r#"{"events":[{"type":"user.interrupt"}]}"#),
                );
                return done(Stop::Interrupted, &null, seen);
            }
            if !got.sse {
                let detail = got.detail();
                let _ = writeln!(err, "ask-claude: no response from the stream ({detail})");
                rec(&null, rounds, "no_response", id);
                return done(Stop::NoResponse(detail), &null, seen);
            }
            let Some(evs) = &got.events else {
                let _ = writeln!(err, "ask-claude: the stream could not be parsed");
                rec(&null, rounds, "parse", id);
                return done(Stop::Unparsable, &null, seen);
            };
            let fold = session::fold(evs);
            if let Some(message) = message(&fold) {
                let _ = writeln!(err, "ask-claude: session error: {message}");
                let kind = crate::text(crate::or(&fold["error"]["type"], &"unknown".into()));
                rec(&fold, rounds, &kind, id);
                return done(Stop::SessionError { kind, message }, &fold, seen);
            }
            let ended = evs.iter().any(|e| {
                matches!(
                    e["type"].as_str(),
                    Some("session.status_idle" | "session.status_terminated")
                )
            });
            if !ended {
                rec(&fold, rounds, "", id);
                return done(Stop::StreamEnded, &fold, seen);
            }
            if fold["stop_reason"] == "requires_action" {
                let count = |key: &str| fold[key].as_array().map_or(0, Vec::len);
                if count("asks") + count("custom") == 0 {
                    let ids: Vec<String> = fold["event_ids"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(text)
                        .collect();
                    let _ = writeln!(
                        err,
                        "ask-claude: the session waits on something this version cannot answer ({}); interrupting",
                        safe(&ids.join(" "))
                    );
                    rec(&fold, rounds, "unanswerable", id);
                    request(
                        sessions,
                        "POST",
                        &format!("/sessions/{id}/events"),
                        Some(r#"{"events":[{"type":"user.interrupt"}]}"#),
                    );
                    return done(Stop::Unanswerable, &fold, seen);
                }
                if count("asks") == 0 {
                    rounds += 1;
                }
                if rounds <= ROUNDS {
                    match hooks.answer(&fold, err) {
                        Some(answer) => {
                            events = Some(crate::tojson(&answer));
                            continue;
                        }
                        None => {
                            rec(&fold, rounds, "", id);
                            return done(Stop::NeedsAction, &fold, seen);
                        }
                    }
                }
            }
            break fold;
        };
        let seconds = t0.elapsed().as_secs();
        if let Some(line) = usage_line(id, &fold, seconds) {
            let _ = writeln!(err, "{line}");
        }
        rec(&fold, rounds.min(ROUNDS), "", id);
        let stop = safe(&text(crate::or(&fold["stop_reason"], &"".into())));
        let stop = match stop.as_str() {
            "end_turn" | "" => Stop::EndTurn,
            "requires_action" => {
                request(
                    sessions,
                    "POST",
                    &format!("/sessions/{id}/events"),
                    Some(r#"{"events":[{"type":"user.interrupt"}]}"#),
                );
                Stop::ToolRounds
            }
            "terminated" => Stop::Terminated,
            "budget_reached" => Stop::BudgetReached,
            other => Stop::Other(other.to_string()),
        };
        done(stop, &fold, seen)
    }
}

/// What one stream of a turn brought, taken a line at a time as the
/// script's `session_stream_read | sse_data | jq -f lib/session.jq` takes
/// it, and kept for `lib/session-fold.jq`.
#[derive(Debug, Default)]
struct Streamed {
    /// the first bytes read, for the no-response message
    head: Vec<u8>,
    /// a `data: ` line came (`grep -q '^data: '`)
    sse: bool,
    /// every event so far, None once a `data:` line was not JSON (the
    /// printer's jq dies there and the fold's fails)
    events: Option<Vec<Value>>,
    /// the first idle or termination was read, or the stream ended
    done: bool,
    /// what the transport said when the stream failed (curl's stderr)
    failure: String,
}

impl Streamed {
    /// Wait for the connected comment, at most [`CONNECT`], taking what
    /// comes before it; true on an interrupt.
    fn connect(&mut self, lines: &transport::Lines, io: &mut Io<'_>) -> bool {
        let deadline = Instant::now() + CONNECT;
        while !self.done {
            match lines.next_until(deadline) {
                Some(Next::Line(line)) => {
                    let connected = line.starts_with(b": connected");
                    self.take(&line, io);
                    if connected {
                        break;
                    }
                }
                Some(Next::Interrupted) => return true,
                Some(next) => self.end(next),
                None => break,
            }
        }
        false
    }

    /// Read to the first idle or termination, or the end; true on an
    /// interrupt.
    fn read(&mut self, lines: &transport::Lines, io: &mut Io<'_>) -> bool {
        while !self.done {
            match lines.next() {
                Next::Line(line) => self.take(&line, io),
                Next::Interrupted => return true,
                next => self.end(next),
            }
        }
        false
    }

    fn end(&mut self, next: Next) {
        if let Next::Failed(e) = next {
            self.failure = e.to_string();
        }
        self.done = true;
    }

    /// One line, its newline included: printed when it is a `data:` line,
    /// kept for the fold; the turn's stream ends after the first idle or
    /// termination (`sed` quitting on it).
    fn take(&mut self, raw: &[u8], io: &mut Io<'_>) {
        if self.head.len() < 200 {
            self.head
                .extend_from_slice(&raw[..raw.len().min(200 - self.head.len())]);
        }
        let text = crate::sse::decode(raw);
        self.done = ends_turn(&text);
        let Some(json) = text.strip_prefix("data: ") else {
            return;
        };
        if !self.sse {
            self.sse = true;
            self.events = Some(Vec::new());
        }
        // `read -r` in sse_data drops a last line with no newline
        let Some(json) = json.strip_suffix('\n') else {
            return;
        };
        if let Some(events) = &mut self.events {
            match crate::reassemble::fromjson(json) {
                Ok(event) => {
                    let _ = io.out.write_all(session::line(&event).as_bytes());
                    let _ = io.out.flush();
                    *io.seen += 1;
                    io.hooks.event(*io.seen);
                    events.push(event);
                }
                Err(_) => self.events = None,
            }
        }
    }

    /// The start of what the stream said, the transport's complaint
    /// first, as `head -c 200 "$log.err" "$log" | tr -d '\n'`, through
    /// safe, cut at 200 characters.
    fn detail(&self) -> String {
        let failure = self.failure.as_bytes();
        let mut bytes = failure[..failure.len().min(200)].to_vec();
        bytes.extend_from_slice(&self.head);
        let text: String = String::from_utf8_lossy(&bytes)
            .chars()
            .filter(|&c| c != '\n')
            .collect();
        safe(&text).chars().take(200).collect()
    }
}

/// A session stream read up to the turn's end and no further, as
/// `session_stream_read`'s `sed` quits at the first idle or termination
/// and the script then kills its curl. The line that ends the turn is the
/// last one handed over, and the reply is dropped as it is read, which
/// closes the connection: the reader thread ends there instead of holding
/// the stream open beside the next round's, until another event or the
/// 1800 s limit.
struct ToTurnEnd {
    /// None once the turn's end or the reply's has been read
    reply: Option<std::io::BufReader<transport::Reply>>,
    /// the line being handed over, from `at`
    line: Vec<u8>,
    at: usize,
}

impl ToTurnEnd {
    fn new(reply: transport::Reply) -> Self {
        Self {
            reply: Some(std::io::BufReader::new(reply)),
            line: Vec::new(),
            at: 0,
        }
    }
}

impl std::io::Read for ToTurnEnd {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        use std::io::BufRead;
        if self.at == self.line.len() {
            let Some(reply) = self.reply.as_mut() else {
                return Ok(0);
            };
            self.line.clear();
            self.at = 0;
            if reply.read_until(b'\n', &mut self.line)? == 0
                || ends_turn(&crate::sse::decode(&self.line))
            {
                self.reply = None;
            }
        }
        let n = buf.len().min(self.line.len() - self.at);
        buf[..n].copy_from_slice(&self.line[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

/// Whether a stream line is the turn's end: `sed`'s
/// `/"type":"session.status_idle"/q` and its `status_terminated` twin,
/// the dot any one character.
fn ends_turn(line: &str) -> bool {
    const AT: &str = "\"type\":\"session";
    line.match_indices(AT).any(|(i, _)| {
        let mut rest = line[i + AT.len()..].chars();
        rest.next().is_some()
            && ["status_idle\"", "status_terminated\""]
                .iter()
                .any(|end| rest.as_str().starts_with(end))
    })
}

/// A fold's error message, as `api_error` reads it from the fold: None
/// when it has none.
fn message(fold: &Value) -> Option<String> {
    let m = crate::or(&fold["error"]["message"], &Value::Null);
    let text = if m.is_null() {
        String::new()
    } else {
        safe(&crate::text(m))
    };
    (!text.is_empty()).then_some(text)
}

/// `jq -r '.id // empty'` over a create response: the first value's id
/// as text.
fn id_of(body: &str) -> Option<String> {
    let value = serde_json::Deserializer::from_str(body)
        .into_iter::<Value>()
        .next()?
        .ok()?;
    let id = match &value {
        Value::Object(o) => crate::or(o.get("id").unwrap_or(&Value::Null), &Value::Null),
        _ => &Value::Null,
    };
    (!id.is_null()).then(|| crate::text(id))
}

/// `DOLLARS` in `lib/common.bash`: cents, as the API gives them, as
/// `$1.23`; None where jq's `tonumber` fails.
fn dollars(cents: &Value) -> Option<String> {
    let n = match cents {
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => s.parse::<f64>().ok().filter(|n| n.is_finite())?,
        _ => return None,
    };
    let d = n / 100.0;
    let whole = d.floor();
    // jq's `%` truncates both sides to integers
    let cents = ((d * 100.0).round() as i64) % 100;
    let whole = if whole.abs() < 1e15 {
        format!("{}", whole as i64)
    } else {
        crate::text(&serde_json::json!(whole))
    };
    Some(format!("${whole}.{cents:02}"))
}

/// The line `session_turn` prints after a turn: the session, tokens, the
/// cost so far, seconds; None where jq would print nothing.
fn usage_line(id: &str, fold: &Value, seconds: u64) -> Option<String> {
    let u = &fold["usage"];
    let n = |k: &str| crate::text(&u[k]);
    // the one sum the fold computes: jq prints a computed number its own way
    let cache_write = match &u["cache_write"] {
        Value::Number(x) if x.is_f64() => crate::jq_number(x.as_f64().unwrap_or(0.0)),
        v => crate::text(v),
    };
    Some(safe(&format!(
        "[{id} in={} out={} cache_read={} cache_write={} cost={} {seconds}s]",
        n("input_tokens"),
        n("output_tokens"),
        n("cache_read"),
        cache_write,
        dollars(&u["list_cost"])?,
    )))
}
