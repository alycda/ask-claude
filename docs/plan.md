# ask-claude: import claude.sh, then port to Rust

Status legend: `[ ]` not started, `[t]` tests written (red), `[x]` green.
Owner: **A** = Alyssa writes the code, **C** = Claude writes tests/fixtures.

## Decisions (settled 2026-11-02)

| Decision | Choice | Consequence |
| --- | --- | --- |
| Streaming | SSE only, imported from claude.sh as-is | the reassembler is the core; no non-streaming path |
| API key | `ANTHROPIC_API_KEY` only | no `~/.config/anthropic/api_key` fallback; `.env` + `just` dotenv in the container |
| CLI shape | usage spec, subcommands `list` and `resume [chat]` | completion of chat names comes from `usage_cmd` |
| Test seam | `ASK_CLAUDE_REPLAY=<file.sse>` replaces curl | every behaviour test runs offline against recorded fixtures |
| Request log | `ASK_CLAUDE_REQUEST_LOG=<file>` appends each request body | lets replay tests assert what would have been sent (container id reuse) |
| Beta log | `ASK_CLAUDE_BETA_LOG=<file>` appends each request's `anthropic-beta` value | the headers never reach the request log; lets replay tests assert which betas a turn sends (the advisor beta on resume) |
| State dir | `${XDG_STATE_HOME:-$HOME/.local/state}/ask-claude/` | tests point `XDG_STATE_HOME` at a temp dir |
| Providers | contract tests now, implementation in Rust | OpenAI-style SSE is a second reassembler; not worth a bash twin |
| History shape | merges for independent lines, chains for dependencies | see "Graph" |

## Known bugs carried from claude.sh

| Bug | Spec for the fix | Where |
| --- | --- | --- |
| A multi-line paste in the chat loop sends on the first newline | one paste is one user turn | T7 precondition test + F7; under bash >= 5.1 `read -e` already honours bracketed paste, so the fix is the interpreter, not the loop: the container has 5.2, macOS /bin/bash 3.2 does not, so on macOS this waits for the Rust port (reedline) |

## Oracle

claude.sh was the reference implementation. Its three inline jq programs were
extracted verbatim and run over recorded SSE fixtures to produce the goldens in
`tests/fixtures/`. A golden is not a design choice; it is "what claude.sh did".
Change a golden only with a commit message saying why that behaviour was wrong.

claude.sh itself was removed after 0.1.4, once the bash `ask-claude` did
everything it did. It is still in the history: as imported, in "feat: import
claude.sh as originally written", and as last kept, with the security-audit
fixes, at the `v0.1.4` bookmark (`jj file show -r v0.1.4 docs/claude.sh`).

The bash `ask-claude` was the oracle after that, through the Rust port. It
was removed with `lib/` in "chore: remove the script and lib/" (phase 5) and is
kept at `v0.3.3` (`jj file show -r v0.3.3 ask-claude`). Since then the oracle
is the goldens, frozen, and the live contracts. Nothing is left to regenerate
a golden from: a new fixture's golden is the Rust binary's output, read line
by line in the commit that adds it, and an existing golden still changes only
with a commit message saying why it was wrong.

Fixtures (recorded 2026-11-02 against api.anthropic.com, ids redacted):

| File | What it exercises |
| --- | --- |
| `sse/text.sse` | one text block, `end_turn` |
| `sse/thinking.sse` | summarized thinking block + text, signature delta |
| `sse/code-execution.sse` | `server_tool_use` + `bash_code_execution_tool_result` + text, container id |
| `sse/error.sse` | HTTP 404, non-SSE JSON error body |

Missing on purpose: a `pause_turn` fixture (cannot be forced) and a `refusal`
fixture (should not be forced). Both paths are covered by hand-written
fixtures derived from `text.sse` with the `stop_reason` edited.

## Graph

```file
└─ P   docs: plan                                         (this file)
   └─ T0  test: harness + fixtures + goldens              C
      ├─ T1  test: reassembler        → F1 feat: lib/reassemble.jq   A
      ├─ T2  test: stream printer     → F2 feat: lib/stream.jq       A
      ├─ T3  test: request builder    → F3 feat: lib/request.jq      A
      ├─ T4  test: usage spec         → F4 feat: subcommands         A
      ├─ M1  merge: phase 1 (F1..F4)                                 A
      └─ T5..T9 chain (rebase onto M1 when it exists)                C
           T5  test: one-shot via replay + live hurl → F5            A
           T6  test: history, list, resume          → F6            A
           T7  test: chat loop                      → F7            A
           T8  test: skills + container             → F8            A
           T9  test: provider contracts (hurl)      → F9 spec flag  A
```

Rule: a `feat` commit is a child of its `test` commit. The test commit is red;
the feat commit turns it green with no edit to the test. If the test has to
change, that is its own commit with the reason in the message.

## Phase 1: pure functions (no network)

| # | Commit | Files | Validation | Status |
| --- | --- | --- | --- | --- |
| T0 | test: harness | `mise.toml` (+bats), `justfile` (`test-unit`, `test-live`), `tests/fixtures/**`, `tests/unit/helpers.bash` | `just test-unit` runs, 0 tests | [t] |
| T1 | test: reassembler goldens | `tests/unit/reassemble.bats` | `jq -s -f lib/reassemble.jq fixture` == `fixture.message.json`, 3 fixtures | [x] |
| F1 | feat: lib/reassemble.jq | the `jq -s` program from `call()`, verbatim | T1 green | [x] |
| T2 | test: stream printer goldens | `tests/unit/stream.bats` | `jq -rj -f lib/stream.jq` == `fixture.stream.txt` | [x] |
| F2 | feat: lib/stream.jq | the `--unbuffered -rj` filter, verbatim | T2 green | [x] |
| T3 | test: request builder goldens | `tests/unit/request.bats` | 4 arg sets == `request/*.json`; `skills_json` == `skills.json` | [x] |
| F3 | feat: lib/request.jq + lib/skills.jq | the `jq -n` body and the `$SKILLS` parser | T3 green | [x] |
| T4 | test: usage spec | `tests/unit/spec.bats` | `--help` lists `list`/`resume`; `usage explain` binds every flag; `resume [chat]` optional | [x] |
| F4 | feat: subcommands in the spec | `ask-claude` `#USAGE` block only | T4 green, `just lint` | [x] |

jq file contract: each `lib/*.jq` is a complete program (`jq -f`), takes its
inputs exactly the way claude.sh passed them (`--arg m`, `--argjson max`,
`--arg sys`, `--arg eff`, `--arg skills`, `--arg cid`, `--slurpfile msgs`),
so the goldens stay valid and the Rust port has one shape to match.

## Phase 2: the live path

| # | Commit | Validation | Status |
| --- | --- | --- | --- |
| T5 | test: one-shot | replay `text.sse`: stdout is `pong`, stderr has the `[model in= ... ]` usage line, history gets 2 turns; replay `error.sse`: exit 1, user turn removed; `tests/anthropic-stream.hurl` live: `message_start` and `message_stop` present | [t] |
| F5 | feat: one-shot | curl \| tee \| printer, then reassembler; `ASK_CLAUDE_REPLAY` short-circuits curl | T5 green, `just test-live` |
| T6 | test: history | `list` empty → no output, exit 0; `list` with 2 files → newest first, turn count, first-prompt excerpt; `resume` unknown → exit 2; `resume <prefix>` picks the match; empty histories skipped | [t] |
| F6 | feat: history files | one JSON array per chat under the state dir | T6 green |
| T7 | test: chat loop | stdin `/new`, `/history`, `/quit`; empty chat file removed on quit; `resume with:` hint printed | [t] |
| F7 | feat: chat loop | `read -e -p "> "` loop from claude.sh | T7 green |
| T8 | test: skills | request golden with `-s pptx,skill_x@skver_1`; replay `code-execution.sse` writes `$HIST.container`; next request carries `container.id` | [t] |
| F8 | feat: skills + container persistence | | T8 green |

## Phase 3: providers (contracts only)

| # | Commit | Validation | Status |
| --- | --- | --- | --- |
| T9 | test: provider contracts | `tests/providers/openai-compatible.hurl`, run by `just test-openai` with `base_url`, `api_key`, `model` from `OPENAI_BASE_URL`, `OPENAI_API_KEY`, `OPENAI_MODEL`: `POST /chat/completions`, `stream: true`, `chat.completion.chunk`, `finish_reason: stop`, `data: [DONE]`; one provider per run (Venice is a base URL, not a provider), never run by `just test` | [t] |
| F9 | feat: `--provider` in the spec | `flag "-p --provider <provider>" default="anthropic"`; bash rejects anything else with exit 2 and the message "not implemented in the bash version, see docs/plan.md" | T9 unchanged, spec test extended |

Venice is OpenAI-compatible at `https://api.venice.ai/api/v1` (Bearer auth;
accepts `max_completion_tokens` and `stream_options`; `venice_parameters` is
its only extension, `store` and `user` are accepted and ignored). OpenAI chat
streaming: `data:` lines carrying `chat.completion.chunk` objects, terminated
by `data: [DONE]`. One reassembler covers both; it is written once, in Rust.

| `-p openai` against | `OPENAI_BASE_URL` | `OPENAI_API_KEY` | `OPENAI_MODEL` |
|---|---|---|---|
| OpenAI | `https://api.openai.com/v1` | an OpenAI key | `gpt-4.1-mini` |
| Venice | `https://api.venice.ai/api/v1` | a Venice key | `gemini-4-argon` |

## Phase 3b: sessions on Managed Agents (0.2.x)

Planned in `docs/plans/2026-11-05-001-feat-managed-agents-sessions-plan.md`;
the units there are the commits here. 0.2.0: U1 fixtures and goldens, U2
`lib/session.jq` and `lib/session-fold.jq`, U3 the `agent` command in the
spec, U4 one shot, U5 chat, resume, list, U6 tool confirmations, U7 live
contracts (`just test-agents`) and recipes. 0.2.1: U8 files. 0.2.2: U9
vaults, repository, memory. 0.2.3: U10 session operations. The one-stream-
per-turn seam (`ASK_CLAUDE_REPLAY` as a directory of turns) is the bats
seam for all of it, and the Rust `Provider` trait gains a `Sessions`
transport at R7.

## Phase 4: Rust port

Crate `ask-claude` in `rust/` (own line, merged when it reaches parity). The
scaffold, the tests and the benchmarks exist (2026-11-05); Alyssa writes the
Rust, one unit per commit, each turning its `r<N>_*` tests green: `just
rust-test`, `just rust-lint`, `just parity`, then `just test-rust` from R5.

| # | Commit | Validation | Status |
| --- | --- | --- | --- |
| R0 | chore: cargo scaffold, clap + usage-lib 7 | `rust/`: `src/cli.rs` mirrors the `#USAGE` block, `--usage-spec` prints it through `usage-lib` 7.3.0, the version of the `usage` CLI (env and value arity read back from clap); `just parity` runs `usage diff ask-claude <(ask-claude --usage-spec)`: 0 breaking. `src/lib.rs` is the shape with `todo!()` bodies; `rust/tests/goldens.rs` and `rust/tests/cli.rs` the red tests; `rust/benches/goldens.rs` the criterion benchmarks | [x] |
| R1 | feat: SSE event types (serde) | `sse::parse` on every data line of every `sse/*.sse` and `sessions/**.sse` fixture, `kind()` equal to the JSON type (`r1_*`; green with the placeholder `Event`, which the port may make an enum) | [x] |
| R2 | feat: reassembler | `reassemble::message(events) == *.message.json` as `serde_json::Value`, tool inputs parsed and `partial` gone (`r2_*`) | [x] |
| R3 | feat: request builder | `request::body(args) == request/*.json` for plain, system-effort, skills, container, web, mcp, everything; `request::skills` (`r3_*`) | [x] |
| R4 | feat: stream printer | `stream::line` concatenated == `*.stream.txt` bytes; `stream::safe` (`r4_*`) | [x] |
| R5 | feat: transport trait, replay impl | `transport::Transport` with `ASK_CLAUDE_REPLAY` (a file, or a directory of turns) and `ASK_CLAUDE_REQUEST_LOG`; `r5_one_shot_through_replay_prints_pong`, then `just test-rust` (the bats suite with `ASK_CLAUDE_BIN` at the Rust binary) | [x] |
| R6 | feat: history, list, resume, chat loop, sessions, event log lines | the same bats files, same `XDG_STATE_HOME` seam; `session::{line, fold, create_body, history}` against the U1 goldens (`r6_*`); the event log (`docs/plans/2026-11-07-001-feat-request-event-log-plan.md`) is `tests/unit/events.bats`, the same line shape as `lib/event.jq`'s goldens | [x] |
| R7 | feat: `Provider` trait: `Anthropic`, `OpenAiCompatible { base_url }`, and the `Sessions` transport (one stream per turn, events sent after the stream opens) | `tests/providers/openai-compatible.hurl` green; `tests/agents/*.hurl` green; `--web` and `--mcp` through `request::body` | [x] |
| R8 | chore: `just test-rust` green, `just rust-bench` recorded | both binaries green on the whole suite; `just parity` 0 breaking; the three live hurl sets green; bash stays the oracle until R8 is merged | [x] |

Parity gate before replacing the bash binary: every bats test green on both,
`usage diff` empty, the three live hurl files green.

### The phase 4 gate

R8 is the last row of phase 4. Its validation was met on 2026-11-14 and is
recorded in `verified(1.0.0): the gate passed on rust-parity@ 2026-11-14`:
both binaries green on the whole suite, `just parity` 0 breaking, the three
live hurl sets green. The row is checked for that. That gate built the
benchmarks (`cargo bench --no-run`) and recorded no timing, so steps 1 to 5
below are a rerun and step 6 is new. The gate, in order (the row above says
`just rust-bench` and `just rust-lint`; the recipes are `just bench` and
`just lint`):

1. `just lint-bash`, `just lint`, `just actionlint`
2. `just unit-tests`, `just pty-test`: the script
3. `just rust-test`, `just test-rust`: the Rust binary on the same suite
4. `just parity`: 0 breaking
5. `just test`, `just test-openai`, `just test-agents`: live, with keys
6. `just bench`, `just bench-compare`: recorded in the verified commit's
   body, `rust/target/bench-compare/summary.md` pasted whole

`just bench-compare` times the script against the Rust binary, so this gate
is the last place that comparison can be made: phase 5 removes one side of
it. "The Rust binary is faster" is a claim only once this table exists.

## Phase 5: the Rust binary alone

Planned 2026-11-18. The script needs bash 4.4 for `--mcp` (`${v@Q}`,
`${h^^}` in `lib/config.bash`) and bash 5.1 for a paste in the chat loop;
the machine it was written for has `/bin/bash` 3.2 and runs the Rust binary.
Phase 5 removes the script the way claude.sh was removed after 0.1.4. It
starts from the verified phase 4 gate and changes no behaviour of the Rust
binary: `usage diff` between the last script and the first snapshot is empty.

### Decisions (proposed 2026-11-18, not settled)

| Decision | Choice | Consequence, and the alternative not taken |
| --- | --- | --- |
| Oracle | the goldens, frozen, and the live contracts | `lib/*.jq` goes with the script. A new fixture's golden is the Rust binary's output, read line by line in the commit that adds it. Not taken: `lib/*.jq` kept under `tests/` as a test-only oracle, which keeps a second implementation to write for every feature |
| Spec | clap is the source; `ask-claude.usage.kdl` at the root is its tracked snapshot | the `#USAGE` block was both source and record. `just effort-floor` and review need a spec in the tree at every version commit, without building an old binary. Not taken: `effort-floor` builds the last version's binary, which needs a toolchain and minutes for a diff |
| Black-box suite | bats stays, run against the Rust binary | about 260 of the 364 tests drive a binary through the replay seam and do not care what it is written in. The developer's machine still needs bash for bats, the justfile's shebang recipes, `tools/effver/` and `tests/record-session.sh`; a machine that only runs the binary needs none |
| jq-program tests | deleted, after each assertion has a twin in `rust/tests/goldens.rs` | `reassemble`, `stream`, `request`, `session`, `event` and the three `*-steps` files (92 tests) run `jq -f lib/*.jq` and test nothing once it is gone; so does one test in `agent-chat.bats`, over `lib/session-history.jq` |
| Crate location | `rust/` stays | moving it to the root rewrites every path in CI, the justfile and the docs for no change an adopter sees |
| Recovery | a bookmark at the last version that ships the script | `jj file show -r <bookmark> ask-claude`, as `v0.1.4` keeps claude.sh |

### Graph

```file
└─ P5  docs: plan phases 5 and 6                           (this section)
   └─ R8  chore: the parity gate recorded → V4 verifier    A
      ├─ D1  test: the spec snapshot  → D2 feat: effort-floor reads it   C, A
      ├─ D3  test: Rust twins of what the script's tests pin             C
      ├─ M5  merge: the spec line and the twins line                     A
      └─ D4  test: the suite runs the Rust binary                        C
         └─ D5  chore: remove the script and lib/                        A
            └─ D6  docs: one binary                                      C
               ├─ D7  fix: no help text or doc comment says bash does   C
               ├─ D8  test: a bare help is refused                       C
               │  └─ D8a test: help after -- is refused too → D9 feat    C, A
               └─ M6  merge: the review fixes                            C
                  └─ V5 verifier → version                               A
```

D1 and D3 are independent: one adds a file the tools read, the other adds
Rust tests. D4 needs both, because it deletes the tests D3 twins and the
`parity` recipe D2 replaces. D5 needs D4: until the suite no longer defaults
to the script, removing it turns every test red at once.

| # | Commit | Files | Validation | Owner | Status |
| --- | --- | --- | --- | --- | --- |
| D1 | test: the spec snapshot | `ask-claude.usage.kdl` (the output of `ask-claude --usage-spec`, the golden); `rust/tests/cli.rs`; `tests/unit/effort-floor.bats` | red until D2 for exactly three tests in `effort-floor.bats`: the floor with the snapshot at both commits; with the script at the last version and the snapshot at the tip (the one release that spans the removal); with both in one commit, where the snapshot is the one read. Green on arrival, and red on the parent only because the file is not there: `--usage-spec` equals the snapshot byte for byte. Green before and after: with neither, "nothing to compare" | C | [x] |
| D2 | feat: `effort-floor` and `check-spec` read the snapshot | `tools/effver/effver.just`, `justfile` | D1 green, no edit to it. `just spec` rewrites the snapshot; `just check-spec` fails when it is stale and replaces `just parity` in `rust.yml`. `effort-floor` reads `ask-claude.usage.kdl` at the last version commit and falls back to `ask-claude` when that commit has no snapshot. `just parity` stays as a recipe until D5 | A | [x] |
| D3 | test: Rust twins of what the script's tests pin | `rust/tests/goldens.rs`, `rust/tests/cli.rs` | green on arrival: it moves assertions, it adds no behaviour. Each assertion in the eight jq-program bats files, and the `session-history.jq` test in `agent-chat.bats`, is matched to a test in `goldens.rs` in the commit body, or ported. Each of the 14 `bash-only` tests gets the disposition below. A test that turns out red is a parity bug and gets its own test-then-feat pair before M5. Done: 24 twins added, none red; the commit body has the table | C | [x] |
| D4 | test: the suite runs the Rust binary | `tests/unit/helpers.bash`, `tests/unit/*.bats`, `justfile` | `BIN` defaults to `rust/target/debug/ask-claude`; `unit-tests` builds first; `test-rust`, `pty-test`, `step` and the `bash-only` and `rust-only` tags are gone; `spec_file` has one branch; the eight jq-program files, the `session-history.jq` test and the `bash-only` tests are deleted. `just unit-tests` green with the script still in the tree and unread: `chmod -x ask-claude` changes no result. Also `bash.yml`, which ran `just pty-test` and had no Rust toolchain: it installs one and runs the suite once | C | [x] |
| D5 | chore: remove the script and `lib/` | `ask-claude`, `lib/`, `justfile` (`_help`, `_agents-help`, `ask-bash`, `bench-compare`, `parity`, `check-version-line`, the `sed` in `bump`), `mise.toml` and `mise.lock` (hyperfine), `.github/workflows/` (`bash.yml` becomes the bats job on the Rust binary; `rust.yml` loses the `ask-claude` path and `continue-on-error`; the `spec` job in `lint.yml` reads the snapshot; the `entity-diff.yml` comment) | `git grep -n 'lib/.*\.bash\|\./ask-claude'` finds no recipe or workflow; `just lint-bash` still covers bats, `tools/` and `tests/record-session.sh`; `just unit-tests`, `just rust-test`, `just check-spec`, `just actionlint` green. Also `tests/record-session.sh`, which sourced `lib/common.bash` for `safe_text` and now carries it; `r0_usage_spec_is_the_bash_spec` in `rust/tests/cli.rs`, which diffed against the script; and the `help` recipes, which ran `./ask-claude` from the build directory | A | [x] |
| D6 | docs: one binary | `README.md` (install, no runtime dependencies, the bash 5.1 line gone), `AGENTS.md`, `CONCEPTS.md` (Oracle, Unit suite, Usage spec, Parity gate), `CODING_STANDARDS.md` (the jq-program rules and the bash-arithmetic rule retired, each with the commit that retired it), this file's Oracle section | no document names a file D5 removed, except as history at the bookmark. Doc comments in `rust/src` that cite `lib/*.jq` stay: they name the oracle a function was matched against. Kept, not retired: the bash-arithmetic rule, because `tools/effver/check-effver` is still bash and still does that arithmetic. `REVIEW.md` is touched too, where it said what a golden is | C | [x] |
| D7 | fix: no help text or doc comment says bash does | `rust/src/cli.rs` (the `-p` help and the module comment), `rust/src/lib.rs` (`version`), `ask-claude.usage.kdl` (`just spec`) | from the review of PR 15. `--help` said `-p openai` is not implemented in bash, and two doc comments described a script that copies `VERSION` and a `usage diff` against `../ask-claude`. `d1_usage_spec_is_the_tracked_snapshot` stays green because the snapshot moves in the same commit; `just effort-floor` stays micro, help text only. Doc comments that give bash as the reason a behaviour was matched stay, as in D6 | C | [x] |
| D8 | test: a bare `help` is refused, not sent | `tests/unit/refuse.bats` | from the review of PR 15: `ask-claude help` and `ask-claude agent help` sent the word as a turn, because `disable_help_subcommand` makes it the positional prompt. Red until D9 for exactly the refusals: `help` in any case, alone or after flags, and `agent help`, each exit 2 with a hint that names `--help` and `-- help`, before the key check, with no request and no history file. Green before and after: `-- help`, `agent -- help` and a longer prompt that starts with help are sent. Not taken: matching only an argv that is exactly `help`, which lets `-m x help` through | C | [x] |
| D8a | test: `help` after `--` is refused too | `tests/unit/refuse.bats` | changes D8, which pinned the opposite, on the maintainer's decision of 2026-11-20: a one-word `help` gives the model nothing to act on even when it is meant, so `--` is no escape and the hint names `--help` only. Red until D9 for D8's refusals plus `-- help`, `-m x -- help` and `agent -- help`, and stderr must not name `-- help`. Green before and after: a longer prompt that starts with help, and `help?`, from `ask-claude`, and the longer prompt from `agent`. The rule becomes a test of the parsed prompt alone, with no look at argv for `--`. Not taken: D8's escape, which keeps a way to send the word in a continued Chat or to an Agent whose system prompt answers it; `help me` or `help?` covers that | C | [ ] |
| D9 | feat: refuse a bare `help` before any request | `rust/src/` | D8a green, no edit to it; then V5 again, since the tree under `verified(0.4.0)` changed, and a line in the 0.4.0 section of `CHANGELOG.md`. The version stays 0.4.0: it was never merged | A | [ ] |

The 14 `bash-only` tests (12 tagged, and the 2 of `argv.bats`, tagged as a file):

| Test | Disposition |
| --- | --- |
| `agent-confirm`: an always answer left by an earlier process with this PID | deleted: the Rust binary keeps the grant in memory (`session.rs`), so there is no file to plant |
| `chat`: bash >= 5.1, twice | deleted: `terminal_one_paste_is_one_turn_and_ctrl_d_quits` in `rust/tests/terminal.rs` tests the paste itself |
| `refuse` and `provider`: `-p openai` refused by the bash version | deleted: the Rust binary implements it, under the `rust-only` tests that lose their tag |
| `layout`: both | deleted with `lib/` |
| `agent`: the token never goes on a command line | deleted; the rule stays in `CODING_STANDARDS.md`, and its surface in Rust is the one `Command::new` in `local_mcp.rs` |
| `argv`: both | the same |
| `spec`: the script's copy of the version | replaced: `--version` prints `VERSION` (D3 checks `rust/tests/cli.rs` has it) |
| `provider`: the recording script reads `ANTHROPIC_BASE_URL` | kept, tag dropped, `ask-claude` and `lib` out of its grep |
| `state-dir`: cannot be made private; another account owns it | deleted: `history.rs` tests both messages without a shim |

Gate (V5), in order: `just lint-bash`, `just lint`, `just actionlint`,
`just rust-test`, `just unit-tests`, `just check-spec`, `just test`, `just
test-openai`, `just test-agents`; then, on the machine with `/bin/bash` 3.2,
a release build, one shot, `--mcp` with a query-string URL, and a two-line
paste in the chat loop that is one turn. The last step is the reason for the
phase, so it is in the gate and not left to the release notes.

Version: `usage diff` is empty, so `just effort-floor` says micro. The floor
does not see that adopting this release means building a binary where a
script was copied; the label is the maintainer's.

## Phase 6: colour

Planned 2026-11-18, after phase 5: with one binary there is one printer to
colour and no second set of goldens to keep in step. No TUI: every role
below is a property of a line the binary already prints.

### Decisions (proposed 2026-11-18, not settled)

| Decision | Choice | Consequence, and the alternative not taken |
| --- | --- | --- |
| Flag | `--color <when>`: `auto` (the default), `always`, `never`; global | a spec change: the snapshot moves in the commit that adds it, and an added optional flag keeps the floor at micro |
| `auto` | decided per stream: on when that stream is a terminal, `NO_COLOR` is unset or empty, and `TERM` is not `dumb` | `ask-claude q \| less` keeps the usage line on stderr coloured and stdout plain. `always` and `never` beat the environment. Not taken: `CLICOLOR`, `CLICOLOR_FORCE`, `FORCE_COLOR`, which the flag already covers |
| Existing goldens | none changes | under bats no stream is a terminal, so `auto` is off and every `*.stream.txt` holds byte for byte. Colour has its own goldens, `*.stream.color.txt`, made under `--color=always` |
| Never coloured | the reply's text; history files; event log lines; the request log; a value shown for approval | the reply is the output, and the rest is read by programs or must be shown exactly as encoded (`CODING_STANDARDS.md`, "What reaches the terminal") |
| Sequences | dim, bold, red, yellow and reset, as five constants | the terminal's theme decides contrast. Not taken: 256-colour or truecolor, and a styling crate; `nu-ansi-term` is already in the tree under reedline, but five constants need no dependency and no tree review |
| Spans | a span opens and closes inside one write | no interrupt, error or `SIGPIPE` can leave the terminal coloured, so there is no signal handler to write. SGR is added after `safe`, which is unchanged: an escape in API-controlled text is still removed under `--color=always` |

Roles:

| Line | Stream | Style |
| --- | --- | --- |
| reply text | stdout | none |
| `(thinking) `, `(web_search) `, `(web_fetch) `, `(running code) `, `(mcp <server>) `, `(advisor) `, `(result rc=0) ` | stdout | dim |
| `(result rc=<n>) ` with n not 0, `(advisor error: <code>) ` | stdout | red |
| `[<model> in=… out=… <s>s]`, the agent usage line | stderr | dim |
| `[stopped: …]`, `[pause_turn: …]` | stderr | yellow |
| `ask-claude:` in an error line | stderr | bold red, the prefix only: the message stays at full contrast |
| the chat prompt, the tool name in a confirmation prompt | terminal | bold |

### Graph

```file
└─ V5  the phase 5 gate, verified
   └─ K1  test: --color in the spec     → K2 feat: the flag            C, A
      └─ K3  test: when colour is on    → K4 feat: color::enabled      C, A
         ├─ K5  test: stdout markers    → K6 feat: the stream printer  C, A
         ├─ K7  test: stderr lines      → K8 feat: the stderr lines    C, A
         ├─ K9  test: prompts           → K10 feat: prompts            C, A
         └─ M6  merge: the three printers → V6 verifier → version      A
```

K3 needs the flag K2 parses. K5, K7 and K9 are independent of each other:
each colours a different writer and reads only `color::enabled`.

| # | Commit | Files | Validation | Owner | Status |
| --- | --- | --- | --- | --- | --- |
| K1 | test: `--color` in the spec | `ask-claude.usage.kdl`, `tests/unit/spec.bats` | red for exactly: the snapshot test (the binary has no such flag); `usage` binds `--color` with choices `auto always never`; `--color sometimes` exits 2 before any request | C | [ ] |
| K2 | feat: the `--color` flag | `rust/src/cli.rs` | K1 green; the flag is parsed and read by nothing yet, so every other test is unchanged | A | [ ] |
| K3 | test: when colour is on | `rust/src/color.rs` (the signature, `todo!()` body), `rust/tests/color.rs` | red for exactly the truth table of `color::enabled(when, is_terminal, no_color, term)`: 3 x 2 x 3 x 2 rows, `NO_COLOR` unset, empty and set, `TERM` `dumb` and not | C | [ ] |
| K4 | feat: `color::enabled` | `rust/src/color.rs`, `rust/src/main.rs` | K3 green; one decision per stream, made once at startup | A | [ ] |
| K5 | test: stdout markers | `tests/fixtures/sse/*.stream.color.txt`, `rust/tests/goldens.rs`, `tests/unit/stream.bats` or its successor | red for exactly: each fixture's printer output under colour equals its colour golden; stripping SGR from a colour golden gives the plain golden; an `ESC[31m` inside a text delta is removed under `--color=always`; `--color=always` into a pipe emits SGR and `--color=never` emits none | C | [ ] |
| K6 | feat: the stream printer colours markers | `rust/src/stream.rs` | K5 green; every `*.stream.txt` test unchanged | A | [ ] |
| K7 | test: stderr lines | `tests/unit/oneshot.bats`, `tests/unit/agent.bats` | red for exactly: under `--color=always` the usage line is dim, `[stopped: …]` yellow, the `ask-claude:` prefix bold red, each closed by a reset before its newline; with stdout a pipe and stderr forced on, stdout carries no SGR | C | [ ] |
| K8 | feat: the stderr lines | `rust/src/lib.rs`, `rust/src/agent.rs` | K7 green | A | [ ] |
| K9 | test: prompts | `rust/tests/terminal.rs` | red for exactly: on a pty the chat prompt is bold and `NO_COLOR=1` makes it plain; the confirmation prompt's tool name is bold and the value shown for approval is byte for byte what it was | C | [ ] |
| K10 | feat: prompts | `rust/src/chat.rs`, `rust/src/agent.rs` | K9 green | A | [ ] |

The colour goldens have no oracle to copy. Each is the plain golden with the
role table applied by hand, and K5's commit says so; the role table is what
a later change to a colour golden is argued against.

Gate (V6), in order: `just lint`, `just rust-test`, `just unit-tests`, `just
check-spec`, `just test`; then by eye on a dark and a light terminal theme,
and on the machine phase 5 was for: a reply with thinking, one with a failed
code execution, an error, a chat, `--color=never`, and `NO_COLOR=1`.

Version: one optional flag, so `just effort-floor` says micro. Colour on by
default on a terminal changes what a person sees and nothing a program
reads; the label is the maintainer's.

## Phase 7: retry a transient error before the stream

Planned 2026-11-30. An `overloaded_error` (HTTP 529) or a `rate_limit_error`
(429) ends the turn with exit 1 today, and the user runs the same command
again by hand. Nothing in `rust/src/` retries. This phase retries such a
failure when, and only when, nothing of the reply has been printed. It is
independent of phases 5 and 6: it touches `call` in `rust/src/lib.rs`, not
the printers or the spec.

### Decisions (proposed 2026-11-30, not settled)

| Decision | Choice | Consequence, and the alternative not taken |
| --- | --- | --- |
| What is retried | an error body that came before any `data:` line, whose `error.type` is `overloaded_error`, `rate_limit_error` or `api_error` | nothing was printed, so a second send prints the reply once. Not retried: an `error` event inside a stream (its lines are on stdout already, and a second send would print the reply twice); no response (one cause is the 1800 s limit, and retrying it multiplies a 30-minute wait; telling a refused connection from a timeout needs the `io::ErrorKind` carried into `Received`, a later change); every other type, which the same body gets again. Not taken: deciding by HTTP status, as the SDKs do: `Transport::send` returns no status, and the replay seam has none to record |
| How many, how long | `ASK_CLAUDE_RETRIES`, retries after the first send, default 3, `0` turns retry off; `ASK_CLAUDE_RETRY_MS`, the first wait in milliseconds, default 1000, doubling each retry, with jitter. Each a whole number, else exit 2 before any request, naming the variable, as `ASK_CLAUDE_LOCAL_MCP_TIMEOUT` is refused | the suite sets `ASK_CLAUDE_RETRY_MS=0` and waits for nothing. The jitter and any cap on one wait are the maintainer's; the suite does not time the waits, so they are reviewed by reading. Not taken: a `--retries` flag, a spec change for a setting that is rarely moved per call |
| `retry-after` | not read | the header never reaches `call`: `Transport::send` returns the body alone. Reading it is a `Reply` that carries headers, a change to every transport, later and on its own |
| What the user sees | for each retry, one stderr line `[retrying: <type>, attempt <n> of <max>]` before the wait, in the style of `[pause_turn: continuing, round <n>]`; a retried attempt's `API error` line is not printed; the last attempt's failure prints `ask-claude: API error: <message>` and exits 1, as today | the error type passes through `safe` like every API value (`CODING_STANDARDS.md`, "What reaches the terminal"). Not taken: printing each attempt's `API error` line, which reads as a failure that then is not one |
| The event log | every attempt is a line, a retried one with `error` its type, all with the round they belong to | as every failed round is a line today. A retry does not count as a `pause_turn` round |
| Interrupt while waiting | exit 130 at once, no further send, the user turn dangling | the wait looks at the interrupt flag as the reply loop does (KTD11). Not taken: finishing the wait first, which makes Ctrl-C take up to the longest wait |
| Shape of `call` | a pure step and a driver, in `rust/src/turn.rs`, before the retry is built: `step(turn, outcome) -> (turn, commands)` decides; the driver in `call` sends, waits, prints, saves and logs, in the order the commands give | from John A. De Goes, ["Harnessing AI Models with Effect TS"](https://www.youtube.com/watch?v=0CXrSeK20Jg) (Effect Miami 3, 2026-11-09): an agent is one iteration of a pure step driven by a dumb loop, because a whole loop is a black box that middleware cannot get into. `call` mixes decisions and effects in one loop. The pure parts already stand alone (`request::body`, `reassemble::message`, `stream::line`); the decisions between them (continue a `pause_turn`, the stop line, roll back the user turn, forget the container, and now retry) do not, and are tested only through the replay seam. As a step they are table tests, and retry is one more decision in it, not a loop inside `call`. Not taken: a retry loop nested in `call`, which Y2's black-box tests accept as well; it is the third policy in one loop, and each policy after it costs more |
| Scope | `call` on the Messages path, both providers | an OpenAI-compatible error body is retried only when its `error.type` is one of the three. The sessions path is not retried: sending an event twice can start a turn twice, so a retry there needs an idempotency key the API does not take |

### Graph

```file
└─ P7  docs: plan phase 7                                    (this section)
   ├─ Y0  test: an error naming the container forgets it        C
   │  └─ Y1  refactor: a round's failure says where it stopped  C
   ├─ Y2  test: a transient error before the stream is retried  C
   └─ M7  merge: the typed failure and the retry tests          C
      └─ S1  test: the step decides a round as call does        C
         └─ S2  refactor: call is a step and a driver           A
            └─ S3  test: the step decides a retry               C
               └─ Y3  feat: retry a transient error before the stream  A
                  └─ V7  verifier → version                     A
```

Y1 and Y2 are independent: Y1 changes no behaviour and Y2 tests only
behaviour. Y3 needs both: it decides on Y1's variant and turns Y2 green.
Y0 comes before Y1 because Y1 rewrites a branch no test reached. S1 to
S3 are a chain: S2 makes S1 green and changes no behaviour, so Y2 stays
red through it; S3 tests a decision the step from S2 can make; Y3 turns
Y2 and S3 green together.

| # | Commit | Files | Validation | Owner | Status |
| --- | --- | --- | --- | --- | --- |
| Y0 | test: an API error that names the container forgets the chat's container | `tests/unit/skills.bats` | green on arrival: it pins behaviour Y1 rewrites and no test reached, the `"ontainer"` test in `call` that deletes the skills container file. An error body and an error event inside a stream, each naming the container, remove the file; an `overloaded_error` keeps it. Checked red against a mutant that tests for another word | C | [x] |
| Y1 | refactor: a round's failure says where it stopped | `rust/src/lib.rs` | on the maintainer's decision of 2026-11-30 that the agent writes it. `Failure` was a struct whose `kind` string was the same for an error body before the stream and an `error` event inside it, the one distinction a retry needs; it becomes an enum, `NoResponse`, `Parse`, `Refused { kind, message }` (an error body, nothing printed) and `Stream { kind, message, folded }`. The container check reads the API's message through `Failure::container_gone`, not the line `call` prints. No behaviour changes: `just rust-test`, `just unit-tests` and `just lint` give what they gave on P7. Not taken: an enum of the API's error types, an open set the event log records verbatim, which nothing branches on until Y3, and Y3 needs three of them | C | [x] |
| Y2 | test: a transient error before the stream is retried | `tests/fixtures/sse/overloaded.sse`, `tests/unit/retry.bats`, `rust/tests/cli.rs` | `overloaded.sse` is hand-written, as `error.sse` is recorded: a 529 cannot be forced. Red until Y3 for exactly: an `overloaded_error`, a `rate_limit_error` and an `api_error` body, each followed by `text.sse`, give exit 0, `pong`, two identical requests, one `[retrying: ...]` line and no `API error` line, and a Chat of two turns; four `overloaded_error` bodies with `ASK_CLAUDE_RETRIES=3` give four requests, three `[retrying: ...]` lines, `ask-claude: API error: Overloaded` and exit 1; the event log has a line per attempt; `ASK_CLAUDE_RETRIES` or `ASK_CLAUDE_RETRY_MS` that is not a whole number exits 2 before any request, naming the variable; SIGINT during a wait exits 130 with one request sent and the turn dangling (`rust/tests/cli.rs`). Green before and after: an `error` event inside a stream, `error.sse` (`not_found_error`), and any transient body with `ASK_CLAUDE_RETRIES=0`, each one request and exit 1 | C | [x] |
| M7 | merge: the typed failure and the retry tests | `docs/plan.md` (these statuses) | `just lint` green; `just rust-test` and `just unit-tests` red for exactly Y2's red tests, `y2_ctrl_c_while_waiting_to_retry_exits_130_with_one_request` and six in `retry.bats` | C | [x] |
| S1 | test: the step decides a round as `call` does | `rust/src/turn.rs` (the types and `step`'s signature, `todo!()` body, as K3 adds `color.rs`), `rust/src/lib.rs` (`mod turn`), `rust/tests/turn.rs` | the types are proposed: `Turn` holds the round, the history length before the user turn, the container id, and whether `-s` is on; `step` takes a `Turn` and the round's `Result<Value, Failure>` and returns the next `Turn` and the commands in the order `call` does them today: `Keep` (the reply appended and the Chat saved), `Container(id)`, `Stderr(line)`, `Log { kind, input }`, `Send`, `Forget` (the container file), `Rollback` (the history cut and saved), `Exit(rc)`. Red for exactly a table over the current behaviour: an `end_turn` reply ends in `Exit(0)` after its usage line and log entry; a `pause_turn` below round 8 gives its notice and `Send`, at round 8 the `[stopped: pause_turn]` line and `Exit(0)`; `refusal`, `max_tokens` and any other stop reason give their lines; each `Failure` variant gives its line, its log entry, `Rollback` and `Exit(1)`, and `Forget` only with `-s`, a container id, and `container_gone`. The interrupt checks and `exchange` stay in the driver: they are effects, and a step that reads the interrupt flag is not pure | C | [ ] |
| S2 | refactor: `call` is a step and a driver | `rust/src/turn.rs`, `rust/src/lib.rs` | S1 green, no edit to it; every bats test and every other Rust test unchanged, Y2 still red for exactly its tests. The driver runs the commands in order and does nothing the commands do not say | A | [ ] |
| S3 | test: the step decides a retry | `rust/tests/turn.rs` | red until Y3 for exactly: a `Refused` failure whose kind is one of the three, with an attempt below the limit, gives `Stderr("[retrying: <type>, attempt <n> of <max>]")`, its `Log` entry and `Retry { attempt }`, and no `Rollback`; at the limit, or for any other kind, or for `Stream`, `NoResponse` or `Parse`, the failure commands as in S1; a retry leaves the round number as it was. The step names the attempt and the driver turns it into a wait: the jitter is randomness, an effect, so it stays out of the step. The limit comes into `step` in `Turn`, read from `ASK_CLAUDE_RETRIES` by the driver | C | [ ] |
| Y3 | feat: retry a transient error before the stream | `rust/src/turn.rs`, `rust/src/lib.rs` | Y2 and S3 green, no edit to either; every other test unchanged. The step decides; the driver reads the two variables, waits with jitter while it watches the interrupt flag, and sends again | A | [ ] |

Gate (V7), in order: `just lint`, `just lint-bash`, `just rust-test`, `just
unit-tests`, `just check-spec`, `just test`, `just test-openai`. No live
contract can force a 529, so the live sets show only that a turn that
needs no retry is unchanged; the retry itself is the replay suite's.

Version: two environment variables and no spec change, so `just
effort-floor` says micro. A failure that exited at once now waits up to
the sum of the waits first (about 7 s at the defaults, before jitter); a
script that counted on failing fast sets `ASK_CLAUDE_RETRIES=0`. The label
is the maintainer's.
