---
title: "Session turn as a library function - Plan"
type: refactor
date: 2026-12-17
origin: docs/plans/2026-11-19-001-feat-fleet-on-temporal-plan.md
artifact_contract: ce-unified-plan/v1
product_contract_source: ce-plan-bootstrap
execution: code
---

# Session turn as a library function - Plan

## Goal Capsule

- **Objective:** `turn::Turn::run` runs one turn of one Managed Agents session and returns a typed outcome, and `ask-claude agent` runs every turn through it.
- **Authority:** the fleet plan's U1 (`origin`), the commit "test: one session turn is a function with a typed outcome", and the instruction in the empty commit "TODO: feat: lift session_turn into turn::Turn::run".
- **Stop conditions:** a test in `rust/tests/turn.rs` cannot pass without an edit to that file; a golden or a bats assertion would have to change; the lift needs a behaviour change in `agent`. Each is reported, not worked around.
- **Out of scope:** every other unit of the fleet plan, the version and the CHANGELOG.

---

## Product Contract

### Summary

The turn loop is private to `rust/src/agent.rs`: it prints to the process's stdout and stderr and its result is an exit code. The fleet plan needs the same loop with files in place of the terminal and a result a caller can branch on. This plan fills the scaffold in `rust/src/turn.rs` from the loop in `agent.rs` and makes `agent` its first caller, so there is one loop and the binary is the proof that the lift changed nothing.

### Problem Frame

`rust/src/turn.rs` holds the types (`Start`, `Stop`, `Outcome`, `Hooks`, `Turn`) and a `todo!()` body. `rust/tests/turn.rs` holds 24 tests, red at that `todo!()`. A reference lift on the branch `claude/turn-reference-lift` passes the 24 tests, which shows the scaffold's shape is reachable. It is not the design: it copies seven helpers out of `agent.rs`, `agent` does not call it, and it drops three things the binary does (the transport's complaint for a request that got no response, the `[stopped: ...]` lines, the signal check after an answer).

### Requirements

- R1. All 24 tests in `rust/tests/turn.rs` pass with no edit to that file.
- R2. `ask-claude agent` is unchanged for every case a test covers: stdout, stderr, exit code, the requests sent and the event-log lines. Every existing Rust test and every bats test passes unedited.
- R3. There is one turn loop. `agent` runs every turn (the one shot, a new session in the chat, a line in an existing session) through `turn::Turn::run`, and no second copy of the loop or its helpers stays in `agent.rs`.
- R4. Every line the loop wrote to stderr goes to the turn's `err`, in the same order: API and session errors, the transport's complaint for a request that got no response, the usage line, the `[stopped: ...]` lines and the `[interrupted: ...]` line.
- R5. A caller can tell apart two cases `agent` does not: a stream that ended before the session went idle (`Stop::StreamEnded`) and a session left waiting because the hooks gave no answer (`Stop::NeedsAction`, with nothing sent).
- R6. Nothing under `tests/fixtures/` changes, and neither does the version, the CHANGELOG or `ask-claude.usage.kdl`.

---

## Planning Contract

### Key Technical Decisions

- KTD1. The test commit is the contract: the lift turns `rust/tests/turn.rs` green as written. (session-settled: user-approved — chosen over adjusting the tests to fit the implementation: a test that must change is its own commit with the reason.)
- KTD2. Fixtures and goldens are frozen. (session-settled: user-directed — chosen over regenerating a golden to match new output: no second implementation is left to regenerate them.)
- KTD3. No version bump and no CHANGELOG section. (session-settled: user-directed — chosen over `just bump`: the maintainer writes the version bumps.)
- KTD4. `turn.rs` owns the loop and what only a turn needs: the stream reader (`Streamed`), the reader that stops at the turn's end (`ToTurnEnd`), `ends_turn`, the fold's error `message`, `usage_line`, and the two limits (`ROUNDS`, `CONNECT`). Three helpers that `agent`'s other commands also use (`request` with its no-response body, `id_of`, `dollars`) move with them and become `pub(crate)`; `agent.rs` imports them. Chosen over leaving them in `agent.rs` and importing from `turn.rs`, which would make the library function depend on the command-line module its second caller must not need, and over the reference lift's copies, which would drift.
- KTD5. The function writes everything the loop wrote, including the `[stopped: ...]` and `[interrupted: ...]` lines. Chosen over `agent` printing them from the returned `Stop`: two of them are written before the `user.interrupt` request, whose own failure also writes to stderr, so printing after the return would reorder stderr; and a caller with files would otherwise lose the reason from its record.
- KTD6. The request helper takes the writer the complaint goes to. `agent`'s other commands pass stderr; the turn passes its `err`. Chosen over calling the crate's stderr-only `failed` from the turn, which would put one of the turn's lines outside the turn's `err`.
- KTD7. `agent` maps a `Stop` to its exit code in one function, and that function is the only place exit codes live. The mapping is the table below.
- KTD8. The create is timed apart from the turn. A refused create is logged with the create's own duration; an accepted one restarts the clock, so the seconds on the usage line and in the event log are the turn's alone, as they are today.

### High-Level Technical Design

The table is the shape of the mapping, for review. It is not code.

| `Stop` | Written to `err` by the function | Event log `error` | `agent` exits |
|---|---|---|---|
| `EndTurn` | usage line | none | 0 |
| `BudgetReached` | usage line, `[stopped: budget_reached, ...]` | none | 0 |
| `Other(reason)` | usage line, `[stopped: reason]` | none | 0 |
| `StreamEnded` | usage line | none | 0 |
| `NeedsAction` | usage line | none | 1 (not reachable from `agent`) |
| `Terminated` | usage line, `[stopped: the session was terminated]` | none | 1 |
| `ToolRounds` | usage line, `[stopped: requires_action after N custom tool rounds; interrupting]`, then `user.interrupt` is sent | none | 1 |
| `SessionError` | `session error: ...` | the error's type | 1 |
| `Refused` | `API error: ...` | the error's type | 1, or 130 when a signal stopped the create |
| `NoResponse` | `no response from the stream (...)` | `no_response` | 1 |
| `Unparsable` | `the stream could not be parsed` | `parse` | 1 |
| `Unanswerable` | `the session waits on something this version cannot answer (...)`, then `user.interrupt` is sent | `unanswerable` | 1 |
| `Interrupted` | `[interrupted: sending user.interrupt]`, then `user.interrupt` is sent | `interrupted` | 130 |

One round of the loop, in order: open the stream; wait for its `: connected` line; send what starts the turn or answers the last round, if anything; read to the turn's end; then classify. A signal seen at any of these steps, or while the hooks were answering, ends the turn as `Interrupted`.

### Assumptions

- `agent` exits 0 for `Stop::StreamEnded`. That is what it does today for a stream cut before idle, and a different exit code is a behaviour change that would need its own `test:` commit first. The typed stop is what the fleet caller gets.
- `Stop::NeedsAction` prints the usage line and records one event-log line with no error, like any turn that reached idle. When the round was counted as a custom tool round, the count recorded is the rounds answered. `agent`'s hooks always answer, so `agent` cannot produce this stop; its exit code is 1 so the mapping is total.
- `spent_cents` is the last round's `usage.list_cost`, rounded to whole cents as the usage line rounds it, and 0 when the turn ended before any fold or the value is not a number.
- A write to `err` that fails is ignored. `eprintln!` panics on a failed write, so `agent` now carries on to its usual exit code where it used to panic, when stderr is a file that stops taking writes (`2>file` on a full disk). A closed pipe is not that case: `main` restores SIGPIPE's default, so a closed stderr pipe ends the process, before the lift and after it. No test pins either behaviour, and the pull request says so.
- The `feat:` commit is the child of the empty `TODO:` commit, not of the `test:` commit directly: the branch is pushed, and it is not rewritten here. The maintainer can fold the two when the history is theirs again.
- AGENTS.md gives the implementation to the maintainer. The maintainer started this run, and the pull request says that an agent wrote the `feat:`.
- This container has cargo 1.97.0 and bats 1.13.0; the repository pins rust 1.99.1 and bats 1.14.0. The local gate is evidence, and CI on the pinned versions is the check.

### Scope Boundaries

- No new subcommand, flag or output. `ask-claude.usage.kdl` does not change.
- `Stop::NoResponse` keeps carrying what the stream said, not an error type. The fleet plan lists typing it as an open question for its U4.

#### Deferred to Follow-Up Work

- The fleet plan's U2 to U14.
- A test for `Stop::Interrupted` through the library function. The signal flag is the process's, so the binary's tests cover it.

---

## Implementation Units

### U1. Lift the turn loop into `turn::Turn::run`

- **Goal:** the `todo!()` body becomes the loop from `Agent::turn` and `Agent::create`, and `agent` calls it.
- **Requirements:** R1, R2, R3, R4, R5, R6; KTD1, KTD2, KTD4 to KTD8.
- **Dependencies:** none.
- **Files:** `rust/src/turn.rs`, `rust/src/agent.rs`. Read, not edited: `rust/tests/turn.rs`, `rust/tests/agent.rs`, `rust/tests/goldens.rs`, `tests/unit/*.bats`.
- **Approach:**
  - Move the helpers KTD4 names from `agent.rs` to `turn.rs`, with their doc comments and their unit tests (`usage_line`, `dollars`, `ends_turn`), bodies unchanged.
  - The stream reader writes each event's printed form to the turn's `out`, counts it and calls `Hooks::event`. It also records that the stream ended before a turn-ending line, which is what `Stop::StreamEnded` is decided from.
  - `Start::Create` posts the body, validates the id with `session::id_ok` before it is used, and calls `Hooks::sent` once. `Start::Send` calls `Hooks::sent` once, after the API accepts the events and not for a later answer. `Start::Attach` never calls it.
  - `Hooks::answer` replaces `Agent::answer`. `None` ends the turn as `NeedsAction` with nothing sent. The signal check after the answer stays.
  - In `agent.rs`: a hooks type that holds the confirmation gate and the `--local-mcp` server and answers through `session::answer` with the terminal, as `Agent::answer` does now; one method that builds a `Turn` over the transport, stdout, stderr and the event log; the exit-code function of KTD7. `one_shot` and `chat` start turns with `Start::Create` and `Start::Send`; `Agent::turn`, `Agent::create`'s request, `Agent::interrupt`, `Agent::post_interrupt`, `Agent::answer` and `Agent::event` go.
  - `one_shot` remembers the session when the exit code is 0, and `chat` keeps a created session's id whatever the turn's stop, both as now.
- **Patterns to follow:** the loop at `Agent::turn` is the specification, line for line; `claude/turn-reference-lift` shows how the reader borrows `out` and the hooks. CODING_STANDARDS: what the API controls goes through `safe` before it is written; an id is validated before it names a file or goes into a URL.
- **Execution note:** the tests exist and are red. No test is added in the `feat:` commit; a gap found while implementing gets its own `test:` commit first.
- **Test scenarios** (all existing, none edited):
  - The 24 cases of `rust/tests/turn.rs`: each recorded stream maps to its `Stop` and prints its `.stream.txt` golden to `out`; create, send and attach reach the request log as one, one and no request; a refused create and a created id that is not an id give `Refused` with no session and no stream read; an unanswered confirmation is `NeedsAction` with only the create sent; the cap sends an answer per round and then `user.interrupt`; events are counted across rounds; the usage line is on `err`; one event-log line carries none of the reply's text.
  - `rust/tests/agent.rs` and `rust/tests/goldens.rs`: the binary's output, exit codes and Ctrl-C handling are unchanged.
  - `tests/unit/agent*.bats` and `tests/unit/events.bats`: the same through the shell, including the request log and the event log.
- **Verification:** the Verification Contract, steps 1 to 7.

### U2. Record U1's status in the fleet plan

- **Goal:** the fleet plan says U1's `feat:` exists and what it decided.
- **Requirements:** none of the R-IDs; the origin plan's own status line.
- **Dependencies:** U1.
- **Files:** `docs/plans/2026-11-19-001-feat-fleet-on-temporal-plan.md`.
- **Approach:** replace U1's "Status (amended)" line: the `feat:` is written, `agent` exits 0 for `StreamEnded`, and the function writes the `[stopped: ...]` lines. Nothing else in that plan changes.
- **Test expectation:** none -- documentation only.
- **Verification:** the status line matches the code.

---

## Verification Contract

Run in order. `just` is not installed in this container, so these are the commands its recipes run. Steps 1, 2, 4 and 5 run in `rust/`; the rest at the repository root.

| # | Command | Passes when |
|---|---|---|
| 1 | `cargo test --test turn` | 24 passed, 0 failed |
| 2 | `cargo test` | 186 passed, 0 failed (the 162 that pass today and the 24) |
| 3 | `cargo build`, then `bats tests/unit` with `usage` 7.3.0 on `PATH` | 266 ok, 0 not ok, as on the parent commit |
| 4 | `cargo fmt --check` | no diff |
| 5 | `cargo clippy -- -D warnings` and `cargo clippy --all-targets -- -D warnings` | no warning |
| 6 | `git diff --stat` from the `test:` commit to `HEAD`, over `rust/tests/turn.rs` and `tests/fixtures` | empty |
| 7 | `diff -u ask-claude.usage.kdl <(rust/target/debug/ask-claude --usage-spec)` | empty |

Compare failures by test name, not by count (`docs/solutions/workflow-issues/a-steady-red-baseline-hides-new-failures.md`). The gate is zero failures in steps 1 to 3.

## Definition of Done

- Steps 1 to 7 pass, and their results are in the pull request.
- `agent.rs` has no turn loop and no copy of a helper that `turn.rs` owns.
- The pull request states: an agent wrote the `feat:` at the maintainer's request; `StreamEnded` exits 0; a failed write to stderr is now ignored; the toolchain versions the local gate ran on.
- No version bump, no CHANGELOG section, no `verified(...)` commit: those are the maintainer's at the milestone.
