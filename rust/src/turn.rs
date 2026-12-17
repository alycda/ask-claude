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

impl Turn<'_> {
    /// Run the turn `start` describes, to its end.
    pub fn run(self, start: Start<'_>) -> Outcome {
        let _ = start;
        todo!("the fleet plan, U1: lift session_turn out of agent.rs")
    }
}
