//! One turn of one Managed Agents session, as a function: what starts it
//! goes out, the stream is read to the turn's end, and the result is a
//! typed [`Outcome`] instead of an exit code. `agent` runs it with stdout
//! and stderr; a caller with no terminal (docs/plans, the fleet plan, U1)
//! runs it with files and decides from [`Stop`] what happens next.
//!
//! This is the script's `session_turn` (`lib/agent-turn.bash`) with its
//! writers and its exits made arguments and values, and the only turn
//! loop: what it prints, sends and records is what `agent` always did,
//! byte for byte, and `agent` maps a [`Stop`] back to its exit code.

use std::io::Write;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::stream::safe;
use crate::transport::sessions::Sessions;
use crate::transport::{self, Next};
use crate::{api_error, event, session, text};

/// The custom-tool rounds a turn answers before it gives up on the
/// session (`session_turn`'s cap; confirmations are the user's and do not
/// count).
const ROUNDS: u64 = 8;

/// How long a turn waits for its stream to say it is connected before it
/// sends anyway (`session_stream_open`'s hundred tenths of a second).
const CONNECT: Duration = Duration::from_secs(10);

/// The body `ma_call` stands in for a request that got no response.
const NO_RESPONSE: &str =
    r#"{"error":{"type":"no_response","message":"no response (curl failed or timed out)"}}"#;

/// What stops a session's work: `user.interrupt`.
const INTERRUPT: &str = r#"{"events":[{"type":"user.interrupt"}]}"#;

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

impl Turn<'_> {
    /// Run the turn `start` describes, to its end.
    pub fn run(mut self, start: Start<'_>) -> Outcome {
        let (id, events, opening) = match start {
            Start::Create { body } => match self.create(body) {
                Ok(id) => (id, None, false),
                Err(refused) => return refused,
            },
            Start::Send { session, events } => {
                (session.to_string(), Some(events.to_string()), true)
            }
            Start::Attach { session } => (session.to_string(), None, false),
        };
        Running {
            turn: self,
            id: &id,
            // the create is not the turn's time: the usage line and the
            // event log count from here, as `session_turn` does
            t0: Instant::now(),
            rounds: 0,
            seen: 0,
        }
        .run(events, opening)
    }

    /// `session_create`: POST /v1/sessions; the new session's id, or after
    /// the API error, its line in the event log and the refusal. The id
    /// names a file and goes into URLs, so one that is not an id is
    /// refused here.
    fn create(&mut self, body: &str) -> Result<String, Outcome> {
        let t0 = Instant::now();
        let resp = request(self.sessions, self.err, "POST", "/sessions", Some(body));
        let (kind, message) = match id_of(&resp) {
            Some(id) if session::id_ok(&id) => {
                self.hooks.sent(&id);
                return Ok(id);
            }
            Some(_) => (
                "unreadable".to_string(),
                "the session id is not one (sesn_ and letters, digits, _ or -)".to_string(),
            ),
            None => (
                crate::error_kind(&resp),
                api_error(&resp).unwrap_or_else(|| "unreadable response".into()),
            ),
        };
        let _ = writeln!(self.err, "ask-claude: API error: {message}");
        let seconds = t0.elapsed().as_secs();
        self.log
            .record("session", &Value::Null, 0, seconds, &kind, "", &Value::Null);
        Err(Outcome {
            session: None,
            stop: Stop::Refused { kind, message },
            spent_cents: 0,
            events_seen: 0,
        })
    }
}

/// A turn on a session that exists: its surroundings and what it has
/// counted so far.
struct Running<'a, 'b> {
    turn: Turn<'a>,
    id: &'b str,
    t0: Instant,
    /// custom tool rounds counted, the one at the cap included
    rounds: u64,
    /// events read, over every round
    seen: u64,
}

impl Running<'_, '_> {
    /// `session_turn`: however many streams the turn takes, what starts
    /// it sent on the first (`opening` when that is a [`Start::Send`],
    /// which is reported once accepted) and each answer on the next. One
    /// line in the event log, whatever the outcome.
    fn run(mut self, mut events: Option<String>, mut opening: bool) -> Outcome {
        let null = Value::Null;
        let (fold, cut, waiting) = loop {
            let mut got = Streamed::default();
            let lines = match self.turn.sessions.stream(self.id) {
                Ok(reply) => Some(transport::lines(Box::new(ToTurnEnd::new(reply)))),
                Err(e) => {
                    got.failure = e.to_string();
                    None
                }
            };
            // KTD3: what a turn sends goes out once the stream is
            // connected, so nothing the session emits for it is missed
            let mut interrupted = lines
                .as_ref()
                .is_some_and(|l| got.connect(l, &mut self.io()));
            if !interrupted && let Some(body) = events.take() {
                let resp = self.post(&body);
                if let Some(message) = api_error(&resp) {
                    let _ = writeln!(self.turn.err, "ask-claude: API error: {message}");
                    // ma_call's own body for no response says no_response
                    let kind = crate::error_kind(&resp);
                    self.record(&null, self.rounds, &kind);
                    return self.end(Stop::Refused { kind, message }, &null);
                }
                if std::mem::take(&mut opening) {
                    self.turn.hooks.sent(self.id);
                }
            }
            if !interrupted && let Some(lines) = &lines {
                interrupted = got.read(lines, &mut self.io());
            }
            if interrupted || transport::interrupted() {
                return self.interrupt();
            }
            if !got.sse {
                let detail = got.detail();
                let _ = writeln!(
                    self.turn.err,
                    "ask-claude: no response from the stream ({detail})"
                );
                self.record(&null, self.rounds, "no_response");
                return self.end(Stop::NoResponse(detail), &null);
            }
            let Some(evs) = &got.events else {
                let _ = writeln!(self.turn.err, "ask-claude: the stream could not be parsed");
                self.record(&null, self.rounds, "parse");
                return self.end(Stop::Unparsable, &null);
            };
            let fold = session::fold(evs);
            if let Some(message) = message(&fold) {
                let _ = writeln!(self.turn.err, "ask-claude: session error: {message}");
                let kind = crate::text(crate::or(&fold["error"]["type"], &"unknown".into()));
                self.record(&fold, self.rounds, &kind);
                let kind = safe(&kind);
                return self.end(Stop::SessionError { kind, message }, &fold);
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
                        self.turn.err,
                        "ask-claude: the session waits on something this version cannot answer ({}); interrupting",
                        safe(&ids.join(" "))
                    );
                    self.record(&fold, self.rounds, "unanswerable");
                    self.post(INTERRUPT);
                    return self.end(Stop::Unanswerable, &fold);
                }
                // custom tool calls are answered here, so they are
                // capped; confirmations are the user's, so they are not
                let custom = count("asks") == 0;
                if custom {
                    self.rounds += 1;
                }
                if self.rounds <= ROUNDS {
                    let answer = self.turn.hooks.answer(&fold, self.turn.err);
                    // a signal while the terminal was asked
                    if transport::interrupted() {
                        return self.interrupt();
                    }
                    let Some(answer) = answer else {
                        // counted, but left unanswered
                        if custom {
                            self.rounds -= 1;
                        }
                        break (fold, false, true);
                    };
                    events = Some(crate::tojson(&answer));
                    continue;
                }
            }
            break (fold, got.cut, false);
        };

        let seconds = self.t0.elapsed().as_secs();
        if let Some(line) = usage_line(self.id, &fold, seconds) {
            let _ = writeln!(self.turn.err, "{line}");
        }
        // at the cap the last round was counted but not answered
        self.record(&fold, self.rounds.min(ROUNDS), "");
        let reason = safe(&text(crate::or(&fold["stop_reason"], &"".into())));
        let stop = match reason.as_str() {
            _ if waiting => Stop::NeedsAction,
            "end_turn" => Stop::EndTurn,
            // no idle was read: the stream ended first, or its idle gave
            // no reason
            "" if cut => Stop::StreamEnded,
            "" => Stop::EndTurn,
            "requires_action" => {
                let _ = writeln!(
                    self.turn.err,
                    "[stopped: requires_action after {} custom tool rounds; interrupting]",
                    self.rounds
                );
                self.post(INTERRUPT);
                Stop::ToolRounds
            }
            "terminated" => {
                let _ = writeln!(self.turn.err, "[stopped: the session was terminated]");
                Stop::Terminated
            }
            "budget_reached" => {
                let _ = writeln!(
                    self.turn.err,
                    "[stopped: budget_reached, raise it with: ask-claude agent budget {} <cents>]",
                    self.id
                );
                Stop::BudgetReached
            }
            other => {
                let _ = writeln!(self.turn.err, "[stopped: {other}]");
                Stop::Other(other.to_string())
            }
        };
        self.end(stop, &fold)
    }

    /// Where a stream's events go as they are read.
    fn io(&mut self) -> Io<'_> {
        Io {
            out: &mut *self.turn.out,
            hooks: &mut *self.turn.hooks,
            seen: &mut self.seen,
        }
    }

    /// POST `body` to the session's events; the response body.
    fn post(&mut self, body: &str) -> String {
        let path = format!("/sessions/{}/events", self.id);
        request(self.turn.sessions, self.turn.err, "POST", &path, Some(body))
    }

    /// `event session ...`: the turn's line in the event log, its input
    /// the fold or null.
    fn record(&self, input: &Value, round: u64, error: &str) {
        let seconds = self.t0.elapsed().as_secs();
        self.turn.log.record(
            "session",
            input,
            round,
            seconds,
            error,
            self.id,
            &Value::Null,
        );
    }

    /// After Ctrl-C (or SIGTERM, SIGHUP) in a turn: an `interrupted` line
    /// in the event log and the session told to stop too (R6, KTD11). The
    /// reader thread is left to the process exit.
    fn interrupt(mut self) -> Outcome {
        let _ = writeln!(self.turn.err, "[interrupted: sending user.interrupt]");
        self.record(&Value::Null, self.rounds, "interrupted");
        self.post(INTERRUPT);
        self.end(Stop::Interrupted, &Value::Null)
    }

    /// The outcome: `stop`, and what `fold` (the last round's, or null)
    /// says the session has cost.
    fn end(self, stop: Stop, fold: &Value) -> Outcome {
        Outcome {
            session: Some(self.id.to_string()),
            stop,
            spent_cents: cents(&fold["usage"]["list_cost"]),
            events_seen: self.seen,
        }
    }
}

/// `ma_call`: the response body, or after a request that got none, the
/// transport's complaint on `err` (as curl's on stderr) and the body the
/// script stands in for it.
pub(crate) fn request(
    t: &mut dyn Sessions,
    err: &mut dyn Write,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> String {
    t.call(method, path, body).unwrap_or_else(|e| {
        let _ = writeln!(err, "{}", crate::complaint(&e));
        NO_RESPONSE.to_string()
    })
}

/// Where a stream's events go as they are read: printed, counted, and
/// the caller told.
struct Io<'a> {
    out: &'a mut dyn Write,
    hooks: &'a mut dyn Hooks,
    seen: &'a mut u64,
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
    /// the stream ended, or failed, before the turn did
    cut: bool,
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
        self.cut = true;
    }

    /// One line, its newline included: printed when it is a `data:` line,
    /// counted and kept for the fold; the turn's stream ends after the first idle or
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
                    events.push(event);
                    *io.seen += 1;
                    io.hooks.event(*io.seen);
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
pub(crate) fn id_of(body: &str) -> Option<String> {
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
pub(crate) fn dollars(cents: &Value) -> Option<String> {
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

/// A cost in whole cents: the API's amount, a number or a numeric string,
/// rounded as [`dollars`] rounds it; 0 for none or one that is not a
/// number.
fn cents(amount: &Value) -> u64 {
    let n = match amount {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.parse::<f64>().ok(),
        _ => None,
    };
    // `as` saturates: a negative amount is 0
    n.filter(|n| n.is_finite()).map_or(0, |n| n.round() as u64)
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn usage_line_prints_a_computed_cache_write_as_jq_does() {
        let fold = json!({"usage": {"input_tokens": 1, "output_tokens": 2, "cache_read": 3,
            "cache_write": 18_446_744_073_709_551_615.0_f64 * 1.0, "list_cost": "0"}});
        let line = usage_line("sesn_X", &fold, 1).unwrap_or_default();
        assert!(
            line.contains(" cache_write=18446744073709552000 "),
            "{line}"
        );
    }

    #[test]
    fn dollars_is_the_jq_definition() {
        assert_eq!(dollars(&json!("0")).as_deref(), Some("$0.00"));
        assert_eq!(dollars(&json!("250")).as_deref(), Some("$2.50"));
        assert_eq!(dollars(&json!("7")).as_deref(), Some("$0.07"));
        assert_eq!(dollars(&json!(1234)).as_deref(), Some("$12.34"));
        assert_eq!(dollars(&json!("12.5")).as_deref(), Some("$0.13"));
        assert_eq!(dollars(&json!("abc")), None);
        assert_eq!(dollars(&json!(null)), None);
    }

    #[test]
    fn a_turn_ends_at_the_session_idle_not_the_thread_idle() {
        assert!(ends_turn(
            r#"data: {"id":"x","type":"session.status_idle"}"#
        ));
        assert!(ends_turn(r#"data: {"type":"session.status_terminated"}"#));
        assert!(!ends_turn(r#"data: {"type":"session.thread_status_idle"}"#));
        assert!(!ends_turn(r#"data: {"type":"session.status_running"}"#));
    }
}
