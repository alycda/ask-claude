---
title: "feat: fleet, durable fire-and-review agent runs on Temporal, behind a cargo feature"
type: feat
date: 2026-11-19
amended: 2026-12-17
---

# feat: fleet, durable fire-and-review agent runs on Temporal, behind a cargo feature

## Summary

Add `ask-claude fleet`, built only with `--features fleet`. Each task, a
prompt or a `TASK.md`, becomes one Temporal workflow whose id is the task's
id. Each attempt is one turn of one Managed Agents session. Between attempts
the workflow waits for a review: approve, or reject with notes that become
the next turn. A durable timer races the review, and a budget and an attempt
cap bound the cost. The default build is unchanged: same dependency tree,
same usage spec, same binary.

This is the fire-and-review workflow that ran from May to July 2026, moved
from the stalled dotfiles `fleet` work into the client it drives. It is also
the homework for Temporal Replay 2027: the Agentic SDLC workshop (durable
pipelines, generate/test/fix loops with cost ceilings, approval gates) and
the Workflow Versioning workshop (event history, replay, patching).

### Amended 2026-12-17: two engines, several hosts

The plan now has a second purpose, and it changes the order of the work.
fleet is also how Temporal is evaluated as a vendor for personal use. The
question is what Temporal gives beyond ordinary engineering hygiene. To
answer it, the control loop is built twice behind the same `fleet` commands:
first a plain one (the journal engine: files, a fold, a tick), then the
Temporal one. One list of scenarios is run against both, and the costs of
each are recorded. The first engine is built to be replaced; what it
teaches is the point.

What changed in this amendment:

- Several machines are in scope (R17 to R19). The fleet already spans
  hosts: Managed Agents sessions, Venice through `-p openai`, and Ollama on
  a machine of its own.
- The commands talk to an engine through one seam (R15), and the scenario
  list is the acceptance suite for both engines (R16, Evaluation).
- A session that stops on `requires_action` is a state a person answers,
  not a denial (R20).
- Nothing outward-facing happens before approval. Delivery is a
  deterministic step after it (R21).
- U1 gains the stop that R20 needs, and its red tests are written.
- The Rust SDK risk is restated: the SDK went GA in September 2026.

Requirement and unit numbers from the first version are unchanged. New ones
continue the sequence.

---

## Problem Frame

The original workflow fired headless agents in parallel and reviewed their
output. Its state lived in a terminal multiplexer and the reviewer's head. A
crashed process, a closed laptop or a forgotten pane lost the run: what was
attempted, what it cost, what the reviewer said. The August 2026 billing
change ended headless runs, and the zellij rebuild (`fleet` in dotfiles) is
stalled until year end.

ask-claude already has the pieces a run needs: Managed Agents sessions with a
budget cap, a sandbox and a transcript kept by the API (`agent`), and a
private state directory. It lacks a durable control loop *around* sessions:
one that survives the process, waits days for a review without holding a
thread, and refuses to spend past a ceiling. That loop is what Temporal is
for, and the workflow code lives in the same repository as the client it
drives.

Not a goal: a Temporal-backed `ask-claude agent`. A Managed Agents session
already keeps its own transcript and budget on Anthropic's side, so wrapping
a single session in a workflow would duplicate it. fleet's value is the loop
across turns: review, retry with notes, ceiling, close.

The loop also has to cross machines. A task fired from one host is reviewed
from another, and an attempt may need a runner that only one host has (a
local model). A host that is asleep must delay its attempts, not lose them
and not run them twice. A single-host experiment would not ask Temporal the
questions it is sold on, so the comparison would say little.

---

## Requirements

**Build**

- R1. `cargo build` without the feature produces the same dependency tree and
  the same usage spec as before this plan: `just check-spec` and the `cargo
  tree` snapshot are unchanged.
- R2. `cargo build --features fleet` adds one subcommand, `fleet`, and needs
  nothing on `PATH` that the default build does not (no `protoc`).
  Amended: `fleet` carries the commands and the journal engine and adds no
  dependency. `fleet-temporal` implies `fleet` and adds the Temporal engine
  and its tree. The split is what makes the tree cost a measured number.
- R3. CI builds, lints and tests both feature sets.

**Tasks**

- R4. `ask-claude fleet run <prompt | path/to/TASK.md>` starts one workflow
  per task. A `TASK.md` is read in the dotfiles `tasks/` format (`STATUS`,
  `TAGS`, `## Description`); its directory name is the task id. A prompt
  gets a fresh HUID (`YYYYMMDD-HHMMSS`, UTC) as its id.
- R5. A `TASK.md` with `STATUS: CLOSED` is refused with exit 2. Starting a
  task whose id already has a running workflow is refused with exit 2, naming
  the running workflow.

**Attempts**

- R6. Attempt 1 creates a Managed Agents session for the task, with the
  fleet budget as the session's own budget cap, and sends the task's text as
  the first message. Attempt n > 1 sends the reviewer's notes as the next
  user message on the same session.
- R7. Each attempt's stream is written, through the same printer and `safe`
  as the terminal path, to `fleet/<id>/<n>.stream.txt` under the state
  directory (mode 600). Nothing is printed to the worker's stdout.
- R8. A worker that dies mid-attempt does not send the attempt's message
  twice. The retried activity reattaches to the session and waits for idle.

**Review**

- R9. After each attempt the workflow waits for `ask-claude fleet review
  <id> approve`, or `reject` with notes from `-f <file>` or stdin. A review
  timeout (default 72h) races it. On timeout the workflow ends `expired`
  and changes nothing.
- R10. On approval of a `TASK.md` task, `STATUS` becomes `CLOSED`, written
  through a temp file and rename as `history::replace` writes chats.

**Cost**

- R11. The workflow refuses to start an attempt when the session's reported
  spend has reached the fleet budget, or when the attempt count has reached
  the cap (default 5). It ends `exhausted`. The session's own cap (R6) is
  the backstop if the workflow's view of spend is stale.

**Privacy**

- R12. Workflow history holds ids, paths, counts, cents and outcomes. It
  holds no prompt, reply, notes or file contents. The prompt and the notes
  are files in `fleet/<id>/` (mode 600), and the history carries their
  paths. This is the event log's rule (R6 of the event-log plan) applied to
  a second store.

**Operation**

- R13. `fleet worker` runs a worker until Ctrl-C, draining in-flight
  activities within a grace period. `fleet status <id>` prints a task's
  attempt, spend, session and state; `fleet list` prints the open tasks.
- R14. Workflow code is checked against recorded histories offline in
  `cargo test --features fleet`. A history that no longer replays fails the
  test.

**Engines** (amended)

- R15. `fleet run`, `review`, `status`, `list` and `worker` reach the
  control loop through one seam. Two engines stand behind it: `journal`
  and `temporal`. A task records the engine that runs it. No command's
  arguments, output or exit codes depend on the engine.
- R16. One scenario list (Evaluation) is the acceptance suite for both
  engines. Each scenario is run against each engine and recorded as held,
  not held, or held only with code the plan names.

**Hosts** (amended)

- R17. A task names a runner: `session` (a Managed Agents session) or
  `text` (one stateless request, Anthropic or OpenAI-compatible, no
  tools). A worker says which runners it offers. An attempt runs only on a
  worker that offers its runner. While no such worker is up, the attempt
  waits, and it then runs once.
- R18. `fleet review` and `fleet status` work from a host that is not the
  worker's. What a reviewer reads (the prompt, each attempt's stream, the
  notes) is therefore in a store every host can reach, not only in the
  worker's state directory. Which store is an open decision.
- R19. When two workers could take the same attempt, exactly one runs it.
  A worker that lost its claim while away (asleep, off the network) does
  not write the attempt's result when it returns.

**Needs you** (amended)

- R20. When an attempt's session stops on `requires_action` and no policy
  answers it, the attempt ends `needs-action`. Nothing is denied and
  nothing is interrupted; the session stays idle with the question open.
  `fleet status <id>` shows what is asked (the tool and its input, through
  `safe`). `fleet review <id> allow | deny` answers it, and the attempt
  goes on in the same session. The review timeout covers this wait too.
  `ASK_CLAUDE_CONFIRM=allow | deny` on a worker stays an explicit policy
  for the unattended case.

**Delivery** (amended)

- R21. An attempt produces drafts: files in the session's outputs, commits
  on a branch in its sandbox. The agent publishes nothing. On approval a
  delivery step runs once, keyed by task id and attempt, and records what
  it delivered and where. A rejection or a timeout delivers nothing. The
  session therefore needs read access only; the credentials that write
  (push, publish) stay with the worker that delivers.

---

## Key Technical Decisions

- **A cargo feature, not a second crate (for now).** `fleet = ["dep:temporalio-sdk",
  "dep:temporalio-client", "dep:temporalio-macros", "dep:tokio"]`, off by
  default. Every Temporal type stays in `rust/src/fleet/`, behind
  `#[cfg(feature = "fleet")]`, with fleet's own types at the boundary, so an
  SDK upgrade touches one module. Not taken: a workspace member
  `ask-claude-fleet` binary. It isolates compile time and the lockfile
  further, but costs a second binary to install and a public library surface.
  Revisit if the feature's build time or `Cargo.lock` churn hurts the
  default build.
- **`vendored-protox`, not `protoc`.** `temporalio-protos` compiles its
  protobufs at build time with `protoc` by default. Enabling
  `temporalio-client/vendored-protox` compiles them with the pure-Rust
  `protox` instead, so R2 holds and `mise.toml` gains no build tool for it.
- **SDK default features off.** `temporalio-sdk` defaults to `envconfig` and
  `prometheus`. Keep `envconfig` (`TEMPORAL_ADDRESS` and `temporal.toml`, the
  same configuration the `temporal` CLI reads); drop `prometheus`. Exact
  pins as for every dependency (KTD20): `temporalio-sdk`,
  `temporalio-client` and `temporalio-macros` `=1.2.0` at the time of
  writing, `tokio` exact. The tree is reviewed in the commit that adds them.
  Measured on 2026-11-19: the default build's tree is 110 crates;
  `temporalio-sdk` and `temporalio-client` alone are about 290.
- **Async lives only inside `fleet`.** The crate is synchronous (`ureq`, no
  runtime). `fleet worker` and the client subcommands build a tokio runtime
  in their own `main` branch. Activities call the existing synchronous
  library on `spawn_blocking` and heartbeat from the async side while it
  runs. No other module gains `async`.
- **One session per task, one turn per attempt.** A rejection's notes go to
  the same session, so the agent keeps its context and its sandbox's files.
  Not taken: a fresh session per attempt with the notes prepended. That is
  simpler to retry but loses the sandbox state, and spend is no longer one
  number to read. The session id is recorded in workflow state after attempt
  1.
- **The send is marked before it happens.** `run_attempt` writes
  `fleet/<id>/<n>.sent` (holding the session id) after the API accepts the
  `user.message`. A retried activity that finds the marker opens the
  session's stream and waits for idle instead of sending. This is the
  Managed Agents reconnect rule (a new stream, then the history, then skip
  the events already seen) applied across processes. Without it, R8 fails
  the first time a worker dies between the send and idle.
- **Retries by outcome, not by exit code.** The library's `i32` exit codes
  cannot tell a 529 from a bad agent id. U1 returns a typed turn outcome.
  Non-retryable `ApplicationFailure`s: bad input, budget reached, session
  terminated, session error. Retryable: no response, a stream that ends
  before idle, rate limit and overload. The policy: 3 attempts, 10 s
  initial, backoff 2. Heartbeat timeout 60 s, heartbeats every 10 s, with
  the count of events seen as progress.
- **Review is an Update, the deadline a timer.** `#[update] review(Verdict)`
  sets state. The run loop is `workflows::select!` between
  `ctx.wait_condition(|s| s.verdict.is_some())` and `ctx.timer(review_timeout)`.
  An Update, not a Signal, so `fleet review` learns that the verdict was
  accepted (and refused when no review is pending) before it exits. Use the
  SDK's deterministic `select!`, never `tokio::select!` (the SDK's runtime
  detector flags the latter; `futures::select!` without `biased` slips past
  it).
- **Notes travel as a path.** `fleet review <id> reject` writes the notes to
  `fleet/<id>/<n>.notes.md` (mode 600) and sends that path in the Update.
  The update handler cannot do I/O, and R12 keeps the text out of history.
- **Workflow id is the task id; one task queue.** Id-conflict policy is
  "fail", which is R5's duplicate refusal for free. The task queue is
  `fleet` (configurable), not `ask-claude`, so the planned rename to ask-ai
  does not move running workflows.
- **The usage spec describes the default build.** `ask-claude.usage.kdl` and
  `check-spec` stay feature-less (R1). `fleet` is documented in the README
  and `fleet --help`. See Open Questions for a second snapshot.
- **Local server, persisted.** The development target is `temporal server
  start-dev --db-filename <state>/fleet/temporal.db`. Without
  `--db-filename` the dev server keeps state in memory and a restart loses
  every waiting review. The `temporal` CLI is pinned in `mise.toml`, and
  the SDK's test server is pointed at that binary instead of downloading
  its own.

Amended 2026-12-17:

- **Two engines behind one seam, and the loop written twice.** The seam is
  a trait in `rust/src/fleet/engine.rs`: start a task, deliver a verdict,
  read a status, list open tasks, run a worker. Both engines call the same
  plain, synchronous step functions (run an attempt, close a task,
  deliver); the Temporal engine wraps them as activities. The decision
  logic (what follows an attempt, a verdict, a deadline) is written once
  per engine and is not shared. Not taken: one pure `next(state)` function
  that both engines call. It would hold the two to the same behaviour for
  free, but it would also reduce the Temporal workflow to a shell and hide
  how each engine's logic reads, which is part of what is measured. The
  scenario suite holds them to the same behaviour instead.
- **The journal engine is the codebase's own pattern.** One append-only
  `journal.jsonl` per task; the task's state is a fold of it, as a message
  is a fold of its stream. A worker ticks: read, fold, take the one step
  the state allows, append. A deadline is data (an absolute UTC time in
  the journal), so a restart loses nothing and a late tick still fires it.
  An attempt is claimed with a lease and a fencing number before it runs
  (R19). R12 applies to the journal as it does to a workflow history.
- **Routing is by runner.** Temporal: one task queue per runner
  (`fleet-session`, `fleet-text-<name>`), and a worker polls the queues of
  the runners it offers. Journal: the claim step skips attempts whose
  runner the worker does not offer. The `text` runner exists so routing
  can be exercised now; the tool loop on a stateless API stays deferred.
- **`requires_action` is a stop in fleet.** U1's turn function asks its
  caller for an answer and takes "none" as leave it open. `agent` always
  answers (the gate, the terminal, deny with no terminal), so its
  behaviour does not change. fleet answers only from an explicit policy
  and otherwise ends the attempt `needs-action` (R20). Not taken: deny
  when unattended, as `agent` does. A denial is the agent's to work
  around, and an agent that works around a denied push is the failure
  this workflow exists to prevent.
- **Delivery after approval, by the worker.** The delivery step is
  ordinary code with an idempotency key (R21). The first deliverer copies
  the session's output files into the artifact store. The second pushes
  the session's branch and may open a pull request. Publishing elsewhere
  (HackMD, a static host) is a later deliverer on the same seam. Not
  taken: giving the session a write credential and trusting the prompt.
  Approval would then gate nothing.

---

## High-Level Technical Design

Directional, not compilable. Names are the Rust SDK 1.2.0's.

```text
fleet run TASK.md ──start(id=HUID)──▶ Temporal ◀──poll── fleet worker
fleet review id ───update(review)──▶    │                 ├─ TaskWorkflow (deterministic)
fleet status id ───query(status)───▶    │                 └─ activities (sync lib on spawn_blocking)
                                        │                      run_attempt ─▶ Managed Agents session
                                        ▼                      close_task  ─▶ TASK.md
                                  history (ids, paths,
                                  cents; no text)        state dir: fleet/<id>/{prompt.md,
                                                           <n>.stream.txt, <n>.sent, <n>.notes.md}
```

```rust
#[workflow]
pub struct TaskWorkflow { task: TaskRef, attempt: u32, session: Option<String>,
                          spent_cents: u64, verdict: Option<Verdict>, limits: Limits }

#[workflow_methods]
impl TaskWorkflow {
    #[run]
    async fn run(ctx: &mut WorkflowContext<Self>) -> WorkflowResult<Outcome> {
        let mut input = ctx.state(|s| s.task.input_path());       // prompt.md or TASK.md
        loop {
            if ctx.state(|s| s.over_budget() || s.at_cap()) { return Ok(Outcome::Exhausted) }
            let n = ctx.state_mut(|s| { s.attempt += 1; s.verdict = None; s.attempt });
            let out = ctx.execute_activity(Activities::run_attempt,
                        AttemptIn { id, n, session: ctx.state(|s| s.session.clone()), input },
                        run_attempt_options())?.await?;
            ctx.state_mut(|s| { s.session = Some(out.session); s.spent_cents = out.spent_cents });
            select! {
                _ = ctx.wait_condition(|s| s.verdict.is_some()) => {}
                _ = ctx.timer(ctx.state(|s| s.limits.review_timeout)) => return Ok(Outcome::Expired),
            }
            match ctx.state(|s| s.verdict.clone().unwrap()) {
                Verdict::Approve => { close_if_task_md(ctx).await?; return Ok(Outcome::Approved) }
                Verdict::Reject { notes_path } => input = notes_path,
            }
        }
    }
    #[update] fn review(&mut self, _ctx: &mut WorkflowContext<Self>, v: Verdict) -> Result<(), Refused>;
    #[query]  fn status(&self, _ctx: &WorkflowContextView) -> Status;
}
```

Amended: the sketch above is the Temporal engine with one runner and no
`needs-action` state. With R17 the activity's task queue comes from the
task's runner. With R20 the wait after an attempt has a third way out (an
`allow` or `deny` that sends the answer and waits for the same attempt to
end) and with R21 approval schedules `deliver` before `close_task`.

History per attempt is about a dozen events (activity scheduled, started,
completed; update accepted, completed; timer started, cancelled; workflow
task events). With the default cap of 5, a task stays far under the
51,200-event limit, so no Continue-As-New.

---

## Scope Boundaries

### Deferred to follow-up work

- **zellij panes.** `fleet worker` in one pane and each attempt's stream
  file followed in another. It is a viewer over R7's files and needs nothing
  from the workflow. A separate feature (`zellij`), its own plan.
- **The OpenAI-compatible agent runner.** (The `text` runner of R17 is in
  scope: one request, no tools.) Venice-backed attempts need an agent
  loop on a stateless API: the 1.1.0 local tool loop (`--tools`) on the
  Messages path, then tool calls in `openai.rs`, which today sends text
  only. When both exist, `run_attempt` gains a second runner and the
  workflow does not change. Durability for that loop comes from the
  workflow, since the provider keeps no session.
- **A Messages-path runner with tools** waits for the same 1.1.0 loop.
  Without tools it is R17's `text` runner.
- **Interrupt on cancel.** `fleet cancel <id>` cancelling the workflow and
  the activity sending `user.interrupt`, as Ctrl-C does in `agent`.
- **Temporal Cloud and mTLS.** Several machines are in scope (R17 to R19,
  amended). The hosts are assumed to share a private network, and every
  worker reaches one self-run server over it. A hosted server and
  certificate setup stay out.
- **The event log.** Session turns already append one line each. A `fleet`
  id on those lines is a later, separate change to the log's schema.
- **dotfiles adoption.** `just task` in dotfiles makes `TASK.md` files that
  fleet already reads (R4). Wiring a `just fleet` recipe there waits for the
  dotfiles work to resume.

### Outside this product's identity

- Running or packaging a Temporal server. fleet connects to one; the README
  says how to start the dev server.
- A dashboard. Temporal's web UI (`:8233` on the dev server) is the view of
  every workflow, its history and its pending updates.

---

## Implementation Units

Each `test:` commit is red on its parent for exactly its new tests, and its
`feat:` child turns it green with no test edit (`AGENTS.md`). C writes tests,
fixtures and scaffolds; A writes the implementation. When this plan is
settled, it becomes a phase in `docs/plan.md` with its commit graph.

### U1. A session turn as a library function

- **Goal:** One function that runs one session turn (create or reattach,
  send unless already sent, stream to idle) writing to supplied writers and
  returning a typed outcome. `agent` calls it with stdout and stderr, so
  nothing it prints changes.
- **Requirements:** R6, R7, R8, and the retry decision.
- **Dependencies:** none. Not behind the feature: the extraction is a
  refactor of `agent.rs`.
- **Files:** `rust/src/agent.rs`, `rust/src/session.rs` or a new
  `rust/src/turn.rs`, `rust/tests/agent.rs`.
- **Approach:** lift the turn loop out of the private chat and one-shot
  paths. `TurnOutcome { session, stop: Stop, spent_cents, events_seen }`,
  where `Stop` separates idle with `end_turn`, budget reached, terminated,
  session error, no response and a stream that ended early. Heartbeat
  progress comes from a callback per event, so the activity can report it.
- **Test scenarios:** every existing session golden is byte-identical
  through the new function; each recorded fixture maps to its `Stop`; a
  turn writing to a `Vec<u8>` produces the `.stream.txt` golden; with
  `sent = true` no `user.message` reaches the request log.
- **Verification:** `just rust-test`, `just unit-tests` green; the agent
  goldens untouched.
- **Amended, the scaffold as written** (`rust/src/turn.rs`, bodies
  `todo!()`; a proposal the tests pin, to be changed in its own commit if
  the implementation wants another shape):
  - `Turn { sessions, out, err, log, hooks }.run(Start) -> Outcome`.
  - `Start` is `Create { body }`, `Send { session, events }` or
    `Attach { session }`. `Attach` is "sent = true": it posts nothing.
  - `Hooks` has three methods with defaults: `sent(session)`, called once
    when the API has accepted what starts the turn (where U4 writes R8's
    marker); `event(seen)`, called per event (the heartbeat's progress);
    `answer(fold, err)`, which returns the events that answer a
    `requires_action`, or `None` to leave it open.
  - `Stop` adds to the list above: `NeedsAction` (R20), `Refused` (the API
    refused the create or the events, with the error's type, so U4 can
    tell an overload from a bad id), `Unparsable`, `Unanswerable`,
    `ToolRounds` and `Interrupted`, which are the exits `agent` already
    has. Today a stream that ends before idle folds to an empty stop
    reason and `agent` exits 0; the typed outcome is `StreamEnded`, and
    what `agent` exits with for it is the implementation's call.
  - Not tested: `Interrupted`. The signal flag is process-wide, so a test
    that sets it would interrupt the tests beside it. The bats suite
    covers Ctrl-C through the binary.
- **Status (amended):** built. The `test:` commit was red for exactly the
  tests in `rust/tests/turn.rs`; the `feat:` turns them green unedited
  and `agent` runs every turn through `turn::Turn::run`
  (`docs/plans/2026-12-17-2242-refactor-session-turn-function-plan.md`).
  What the `feat:` decided: `agent` exits 0 for `StreamEnded`, as it did
  for a stream cut before idle; the function writes the `[stopped: ...]`
  and `[interrupted: ...]` lines to its `err`; `NeedsAction` prints the
  usage line and is one event-log line with no error.

### U2. The feature, its dependencies, CI

- **Goal:** `--features fleet` compiles a `fleet` module that is
  `todo!()` bodies, and the default build is provably unchanged.
- **Requirements:** R1, R2, R3.
- **Dependencies:** none (beside U1).
- **Files:** `rust/Cargo.toml`, `rust/Cargo.lock`, `rust/src/fleet/mod.rs`,
  `rust/src/cli.rs` (the `Fleet` variant under `cfg`), `justfile`
  (`build-fleet`, `test-fleet`), the CI workflow, `mise.toml` (the
  `temporal` CLI), a `cargo tree` snapshot for the default build.
- **Approach:** the dependencies in their own commit with the tree reviewed
  in its message (KTD20), then the feature wiring. The CI matrix is
  `{default, fleet}` × `{lint, test}`.
- **Test scenarios:** the default `--usage-spec` equals the snapshot; the
  default `cargo tree -e normal` equals its snapshot; `ask-claude fleet` on
  a default build is an unknown subcommand (exit 2); a fleet build with no
  `protoc` on `PATH` succeeds.
- **Verification:** both CI legs green; `just check-spec` unchanged.
- **Amended:** this unit is the `fleet-temporal` feature and comes after
  the journal engine (see Order). The `fleet` feature itself, with no new
  dependency, arrives with U3. The CI matrix gains a third leg.

### U3. Tasks and the state directory

- **Goal:** Pure functions: read a `TASK.md`, make a HUID, lay out
  `fleet/<id>/` privately, write a prompt or notes file.
- **Requirements:** R4, R5 (the CLOSED half), R12.
- **Dependencies:** U2.
- **Files:** `rust/src/fleet/task.rs`, `tests/fixtures/fleet/tasks/*`,
  `rust/tests/fleet_task.rs`.
- **Approach:** the `TASK.md` grammar is the dotfiles `tasks/README.md` one;
  unknown header lines are ignored and kept. Directory and files go through
  `history::private_state` and the same `fresh`/`replace` helpers as chats.
- **Test scenarios:** OPEN and CLOSED fixtures; a missing `STATUS` line is
  refused; `TAGS` empty and absent; a HUID matches `[0-9]{8}-[0-9]{6}`; the
  directory is 700 and files 600; a symlinked `fleet/` is refused as the
  state directory is; the `STATUS` rewrite changes that line only.
- **Verification:** `cargo test --features fleet fleet_task`.

### U4. Activities

- **Goal:** `run_attempt` and `close_task`, with R8's send marker and the
  retry classification.
- **Requirements:** R6, R7, R8, R10, R11 (the spend it reports).
- **Dependencies:** U1, U3.
- **Files:** `rust/src/fleet/activities.rs`, `rust/tests/fleet_activities.rs`.
- **Approach:** `spawn_blocking` around U1's function with a file writer;
  an async heartbeat loop beside it. `Stop` maps to retryable or
  non-retryable `ApplicationFailure` per the decision. Tests use the SDK's
  `testing` feature (`ActivityEnvironment`) with `ASK_CLAUDE_REPLAY`
  session fixtures, so they stay offline.
- **Test scenarios:** a text fixture writes `1.stream.txt` equal to its
  golden and returns its spend; a `budget.sse` fixture is non-retryable; a
  stream cut before idle is retryable; with `1.sent` present, the request log
  shows no `user.message` and the stream file is completed; `close_task`
  leaves every line but `STATUS` byte-identical.
- **Verification:** `cargo test --features fleet fleet_activities`.
- **Amended:** split in two. The step functions (`run_attempt`,
  `close_task`, and U13's `deliver`) are plain synchronous functions under
  `fleet`, tested without any SDK. Their Temporal wrappers (`spawn_blocking`,
  heartbeat, the failure mapping) are under `fleet-temporal`.

### U5. The workflow and its replay fixtures

- **Goal:** `TaskWorkflow` as designed above, and recorded histories for
  every path through it.
- **Requirements:** R9, R11, R14.
- **Dependencies:** U4.
- **Files:** `rust/src/fleet/workflow.rs`,
  `tests/fixtures/fleet/histories/{approve,reject-approve,expired,exhausted}.json`,
  `rust/tests/fleet_replay.rs`, a recording recipe in `justfile`.
- **Approach:** histories are recorded once against the dev server with
  replayed activities (the session fixtures) and short timeouts, then
  committed. `WorkflowReplayer` runs each one in `cargo test`. Like the SSE
  goldens, a history changes only in a commit that says why the old one was
  wrong.
- **Test scenarios:** each history replays; a `review` with no review
  pending is refused; budget reached after attempt 2 ends `exhausted`
  without scheduling attempt 3; the timer winning ends `expired` and
  schedules no `close_task`.
- **Verification:** `cargo test --features fleet fleet_replay`.

### U6. The commands

- **Goal:** `fleet worker | run | review | status | list`.
- **Requirements:** R4, R5, R9, R13.
- **Dependencies:** U5.
- **Files:** `rust/src/fleet/cli.rs`, `rust/src/cli.rs`, `README.md`.
- **Approach:** connection from `envconfig` (`TEMPORAL_ADDRESS`, the
  `temporal` CLI's profile file). `run` writes `prompt.md` for a prompt
  before starting. A start that hits an existing id is exit 2 naming it.
  `list` filters workflows by type and running status.
- **Test scenarios:** parse tests for each subcommand; `review` with `-f` and
  with stdin; exit codes 0, 1 (server unreachable), 2 (bad input, duplicate,
  closed task).
- **Verification:** parse tests green; the live gate in U8.
- **Amended:** depends on U9, not U5. The commands are written against
  the seam and first run on the journal engine. `run` takes `--engine`
  and `--runner`; `review` takes `allow` and `deny` (R20).

### U7. Break it on purpose

- **Goal:** the Versioning-workshop exercise, kept as a test. Change the
  workflow while a recorded execution is waiting for review, see the
  non-determinism error, fix it with `ctx.patched`.
- **Requirements:** R14.
- **Dependencies:** U5.
- **Files:** `rust/src/fleet/workflow.rs`,
  `tests/fixtures/fleet/histories/pre-patch-*.json`,
  `rust/tests/fleet_replay.rs`, a `docs/solutions/` note if it qualifies
  under the `ce-compound` rule.
- **Approach:** a real change worth having, for example a `run_checks`
  activity (the task's test command) between the attempt and the review,
  added behind `ctx.patched("run-checks")`. Commit the unpatched change's
  failing replay as the `test:` commit's red, then the patch as its green.
- **Test scenarios:** pre-patch histories replay on the old branch; new
  executions take the new branch; removing the `patched` call fails the
  pre-patch replays.
- **Verification:** `cargo test --features fleet fleet_replay`.

### U8. The live gate

- **Goal:** one live run of each path against a real dev server and real
  sessions, as `just test-agents` does for `agent`.
- **Requirements:** all.
- **Dependencies:** U6, U7.
- **Files:** `justfile` (`test-fleet`), `README.md`.
- **Approach:** `just test-fleet` starts the pinned dev server on a temp
  database, a worker, then a task through approve and a task through reject
  then approve, with a 50-cent budget, and archives the sessions after.
- **Verification:** the gate below, recorded as a `verified` commit.

### U9. The engine seam (amended)

- **Goal:** the trait the commands call, and a contract test any engine
  must pass.
- **Requirements:** R15.
- **Dependencies:** U3.
- **Files:** `rust/src/fleet/engine.rs`, `rust/tests/fleet_engine.rs`.
- **Approach:** the contract test is generic over the trait and runs the
  offline scenarios of the Evaluation table with replayed sessions and a
  clock the test moves. Each engine instantiates it.
- **Test scenarios:** approve; reject then approve; expired; exhausted; a
  verdict with none pending is refused; a duplicate id is refused.
- **Verification:** red until an engine exists; U10 turns it green for
  `journal`, U5 for `temporal`.

### U10. The journal engine, one host (amended)

- **Goal:** the control loop as a journal, a fold and a tick.
- **Requirements:** R9, R11, R12, R15.
- **Dependencies:** U4 (the step functions), U9.
- **Files:** `rust/src/fleet/journal.rs`,
  `tests/fixtures/fleet/journals/*.jsonl` and their fold goldens.
- **Approach:** as decided above. Appends are one `write` each, as the
  event log's are. A line the fold does not know is kept and skipped, so
  an old worker reads a newer journal.
- **Test scenarios:** U9's contract; each journal fixture folds to its
  golden; a journal cut mid-line folds as if the line were absent; a tick
  after the deadline expires the task once; killing the worker between
  "claimed" and "sent" runs the attempt once on restart.
- **Verification:** `cargo test --features fleet fleet_engine fleet_journal`.

### U11. Hosts: the store, claims, routing (amended)

- **Goal:** R17 to R19 on both engines.
- **Dependencies:** U10; for Temporal, U5. Blocked on the artifact store
  decision (Open Questions).
- **Files:** `rust/src/fleet/store.rs`, `rust/src/fleet/journal.rs`,
  `rust/src/fleet/workflow.rs`.
- **Approach:** the store is a trait with two operations the engines
  need: put an artifact, and append to a journal only if it has not moved
  (compare and swap). The journal engine needs both. The Temporal engine
  needs only the first, because the server is its shared state; that
  difference is one of the findings.
- **Test scenarios:** the multi-host rows of the Evaluation table, with
  two workers and two state directories on one machine, and a store that
  the test can make unreachable.
- **Verification:** `cargo test --features fleet fleet_hosts`, then by
  hand on two real hosts.

### U12. Needs you (amended)

- **Goal:** R20 on both engines.
- **Dependencies:** U1, U10; for Temporal, U5.
- **Test scenarios:** the `confirm` fixture with no policy ends the
  attempt `needs-action` with no confirmation and no interrupt in the
  request log; `status` shows `bash` and its input through `safe`;
  `review allow` sends one `user.tool_confirmation` and the attempt ends
  with the second stream's output; the review timer expires a task that
  is waiting this way; `allow` with nothing asked is refused.

### U13. Delivery (amended)

- **Goal:** R21, with the output-files deliverer first.
- **Dependencies:** U10; for Temporal, U5.
- **Files:** `rust/src/fleet/deliver.rs`.
- **Test scenarios:** approve delivers once; a worker killed after the
  delivery and before its record does not deliver twice; reject and
  expiry deliver nothing; the record names what went where and holds no
  content.

### U14. The comparison (amended)

- **Goal:** the Evaluation tables filled in for both engines, as a
  document in `docs/solutions/` if it qualifies under the `ce-compound`
  rule.
- **Dependencies:** everything above.
- **Approach:** each scenario is run when its engine first can, and the
  time it took to make it hold is written down then, not reconstructed.

### Order (amended)

```file
U1  the turn function
└─ U3  tasks, the state directory, the `fleet` feature
   └─ U4a the step functions ─ U9 the seam ─ U6 the commands
      └─ U10 the journal engine
         ├─ U12 needs you        (journal)
         ├─ U13 delivery         (journal)
         └─ U11 hosts            (journal)   ← run 1 of the scenarios
            └─ U2  `fleet-temporal`, its tree
               └─ U4b wrappers ─ U5 the workflow ─ U7 break it
                  └─ U11, U12, U13 on Temporal  ← run 2 of the scenarios
                     └─ U8 the live gate ─ U14 the comparison
```

## Evaluation (amended)

Each row is run against each engine and recorded as held, not held, or
held with named code. "Offline" rows are U9's contract test; the others
are run by hand and their steps kept in `justfile` recipes.

| # | Scenario | Offline |
| --- | --- | --- |
| E1 | A worker killed mid-attempt: the message is sent once, the attempt finishes once | yes |
| E2 | The 72h review deadline survives a restart of everything | yes, moved clock |
| E3 | A verdict with no review pending is refused, and the command says so | yes |
| E4 | The loop's code changes while a task waits for review; the task finishes under the new code or fails loudly | yes |
| E5 | An attempt that hangs (no events, no end) is noticed and retried or failed | yes |
| E6 | Two workers on one host: each attempt runs once | yes |
| E7 | Reading what happened to a task a week later: every step, its time, its cost | by hand |
| E8 | An attempt for a runner whose only host is asleep waits, then runs once | by hand |
| E9 | Two hosts claim the same attempt; one proceeds | yes, two state dirs |
| E10 | Review from a host that is not the worker's | by hand |
| E11 | A worker loses the network for an hour mid-attempt and returns; its late result does not overwrite a newer one | yes, store made unreachable |
| E12 | Two hosts' clocks disagree by minutes near the review deadline; the task expires once, or not at all | yes, moved clocks |
| E13 | A worker dies in a tool loop on a stateless runner; finished tool calls do not run again | deferred with the agent runner |

Costs, recorded per engine:

| Cost | How it is measured |
| --- | --- |
| Dependency tree | `cargo tree -e normal` crate count: default, `fleet`, `fleet-temporal` |
| Build time | clean `cargo build --release` of each feature set, same machine |
| Control-loop code | lines in `journal.rs` against `workflow.rs` plus its wrappers, tests excluded |
| Test code | lines of tests and fixtures each engine needed beyond U9's contract |
| Time per scenario | hours from "not held" to "held", written down when it happens |
| What must be running | processes and stores per host, and what breaks when each is down |
| What a failure looks like | for E1, E5 and E11: what the operator sees, and where |

The comparison has one known bias: order. The journal engine is written
while the problem is being learned, and the Temporal engine after it has
been solved once, so time per scenario will flatter the second engine.
The table records hours anyway, to be read with that in mind.

Gate, in order: `just lint`, `just rust-test`, `just unit-tests`, `just
check-spec`, `cargo test --features fleet`, `just test-fleet`; then by hand:
kill the worker mid-attempt and see the attempt finish once on restart, and
restart the dev server while a review is pending and see it still pending.

Version: an opt-in feature with the default build unchanged, so `just
effort-floor` says micro. The label is the maintainer's.

---

## Risks & Dependencies

- **The Rust SDK is new.** Amended: it went GA in September 2026
  (Temporal's changelog, 4 September; the announcement post, 23
  September), so the first version's "public preview" is out of date. It
  is still the youngest of the SDKs. Mitigation as before: exact pins,
  every SDK type in `src/fleet/`, the replay tests as the canary on
  upgrade.
- **Tree size.** The feature roughly triples the dependency tree (tonic,
  prost, tokio and their trees). Only feature builds pay for it, and KTD20's
  review applies once, in the commit that adds them.
- **Managed Agents is in beta**, as in the sessions plan. The recorded
  fixtures and `just test-agents` stay the canary, now for fleet too.
- **Spend lags.** The workflow sees spend after an attempt, not during it.
  The session's own cap (R6) is what stops a runaway attempt.
- **A dev server without `--db-filename`** loses waiting reviews on
  restart. The README and `test-fleet` both pass it.
- **Paths are per host.** Amended: with several hosts a path in a history
  or a journal must name something in the artifact store, not in one
  worker's state directory. U11 changes what R7 and R12 point at; until
  it lands, review works only on the worker's host.
- **The window R8 does not close** (amended). The send marker is written
  after the API accepts the message. A worker that dies between the two
  leaves an accepted message and no marker, and the retry sends again.
  For attempt 1 that is a second session. Both engines have this window;
  neither closes it by itself. A fix to try in U4: write an intent marker
  first, put the task id and attempt in the session's `metadata` (which
  `create_body` does not send today), and on a retry that finds intent
  without a marker, look the session up before creating one.
- **Text at rest on a shared store** (amended). R18 moves prompts, replies
  and notes off the worker and onto whatever every host can reach. That
  store is then the most sensitive thing fleet owns.
- **Two engines is twice the surface** (amended). The journal engine is
  kept only while it teaches something. Removing the loser is a planned
  commit, not a failure.

---

## Open Questions

- Should a fleet build carry its own usage spec snapshot
  (`ask-claude.fleet.usage.kdl`) so completions cover `fleet`, or is
  `--help` enough until the feature is on by default?
- Does `review` belong on the workflow (one Update per verdict) or as a
  child workflow per attempt, so each attempt's history is separate in the
  UI? The plan assumes the former: fewer moving parts, same replay story.
- What should a rejected attempt's notes look like to the agent: the notes
  verbatim, or wrapped with the attempt number and the task's title? This
  decides what U1 sends and is cheap to change behind a patch (U7).
- Default review timeout: 72h fits "fire on Friday, review on Monday"; is
  that the workflow, or should an expired task re-arm instead of ending?

Amended 2026-12-17:

- **Where is the artifact store?** This is the maintainer's decision and
  U11 waits on it. The recommendation is a git repository on the rented
  box's Soft Serve: a host needs only git and its SSH key to reach it,
  a push that is not a fast-forward fails, which is the compare-and-swap the journal engine
  needs, and history is free. Its cost: prompts, replies and notes at
  rest on a rented machine (encrypting them to the hosts' age keys before
  the push answers that, at the price of unreadable diffs). Alternatives:
  an S3-compatible bucket with conditional writes (same exposure, no
  history); a synced folder (no compare-and-swap, so R19 would rest on
  luck); keep everything host-local and fetch over SSH at review time
  (nothing at rest elsewhere, but review fails when the worker's host is
  asleep, which is E10).
- Is the feature split of R2 (`fleet`, `fleet-temporal`) right, or should
  the journal engine be in the default build once it has proven itself?
  The second changes R1.
- `Stop::NoResponse` carries what the stream said, not an error type. An
  authentication error on the stream is "no response" today and would be
  retried under the first version's policy. Should U1 give it a type, or
  should U4 not retry what it cannot classify?
- Can a session wait in `requires_action` for the whole review timeout?
  R20 assumes so. U12's live run checks it once at 72h before the default
  is trusted.

---

## Assumptions

- The `temporal` CLI can be pinned in `mise.toml` through mise's GitHub
  backend (`github:temporalio/cli`) with the lockfile's four platforms. If
  not, the README names the version and the SDK's test server downloads it.
- The session's spend is readable after a turn the way `agent list` reads it
  (`GET /v1/sessions/{id}`).
- Reattaching to a session whose turn is still running, by opening a new
  stream, delivers that turn's remaining events and its idle. The sessions
  plan's reconnect rule says so; U4's fixture confirms it once.
- `temporalio-client/vendored-protox` covers every crate in the tree that
  would otherwise run `protoc`. U2's no-`protoc` build test is where this is
  checked.
- Amended: the hosts share a private network over which each worker
  reaches the Temporal server and the artifact store. Which network is
  the maintainer's.
- Amended: an OpenAI-compatible endpoint over `http` is reached only on
  loopback (`--base-url`'s rule), so a worker that offers an Ollama-backed
  runner runs on Ollama's host.

---

## Sources

- `docs/plan.md` (the loop, KTD20 exact pins, the replay seam) and
  `docs/plans/2026-11-05-001-feat-managed-agents-sessions-plan.md`
  (sessions, budget, reconnect, deny when unattended).
- `docs/plans/2026-11-07-001-feat-request-event-log-plan.md`, R6: no text in
  a store that outlives the turn.
- `rust/src/agent.rs`, `rust/src/transport/sessions.rs` (the `Sessions`
  trait and `ASK_CLAUDE_REPLAY`), `rust/src/history.rs`, `rust/src/openai.rs`
  (text only, which is why the OpenAI runner is deferred).
- dotfiles `effver` branch, `tasks/README.md`: the HUID and `TASK.md` format.
- `temporalio-sdk` 1.2.0 README: `#[workflow]`, `#[update]`, `wait_condition`,
  `timer`, `workflows::select!`, the nondeterminism detector, `patched`,
  `WorkflowReplayer`, the `testing` feature; its `Cargo.toml` features.
- `temporalio-protos` 0.11.0 `build.rs`: `protoc` by default,
  `vendored-protox` optional.
- Temporal Replay 2027 workshops (replay.temporal.io/tickets/sf27): "Agentic
  SDLC: Durable Pipelines for When AI Writes the Code"; "Workflow Versioning
  + Event History".
- Amended: dotfiles `tools/just/work.just` (`chat`, `status`, `sweep`, the
  status sentinel) and the closed pull requests for the zellij `fleet` and
  the ticket-drafts approval gate: the earlier fire-and-review, and where
  "nothing outward before approval" comes from.
- Amended: `rust/src/agent.rs`, `turn` and `answer`: the exits `Stop`
  names, and "with no terminal the answer is deny", which R20 replaces
  for fleet only.