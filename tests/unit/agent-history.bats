#!/usr/bin/env bats
load helpers

# `ask-claude agent history <session>`: the session's messages on stdout,
# then exit. The non-interactive half of `agent resume`, which prints the
# same text to stderr and then reads stdin. Replay serves the chat
# fixture's events.json; history.txt is what the binary prints for it.

export ASK_CLAUDE_AGENT=agent_FIXTURE ASK_CLAUDE_ENVIRONMENT=env_FIXTURE
# stdin is empty: a binary that went on to the chat would print its prompt
# and its "resume with" line on stderr, which the stderr test refuses
history() { ASK_CLAUDE_REPLAY="$FIX/sessions/chat" ASK_CLAUDE_REQUEST_LOG="$TMP/requests.jsonl" "$BIN" agent history "$@" </dev/null; }
STATE_DIR() { echo "$XDG_STATE_HOME/ask-claude"; }

@test "history: the session's messages on stdout, byte for byte, exit 0" {
    history sesn_FIXTURE01 > "$TMP/got.txt"
    assert_golden "$FIX/sessions/chat/history.txt" "$TMP/got.txt"
}

@test "history: nothing on stderr, it is a report and not a chat" {
    run --separate-stderr history sesn_FIXTURE01
    [ "$status" -eq 0 ]
    [ -z "$stderr" ]
}

@test "history: sends nothing to the session and reads no stream" {
    run --separate-stderr history sesn_FIXTURE01
    [ "$status" -eq 0 ]
    [ ! -e "$TMP/requests.jsonl" ]
}

@test "history: a unique prefix of a session started here" {
    mkdir -p "$(STATE_DIR)/sessions"
    printf 'agent=agent_FIXTURE\n' > "$(STATE_DIR)/sessions/sesn_FIXTURE01"
    run --separate-stderr history FIXTURE0
    [ "$status" -eq 0 ]
    grep -q '^agent: pong' <<<"$output"
}

@test "history: an id that is neither a session id nor a prefix exits 2" {
    run --separate-stderr history nope
    [ "$status" -eq 2 ]
    [ -z "$output" ]
    # the words budget, archive and files answer the same id with
    grep -q 'nope' <<<"$stderr"
    refute grep -q 'unexpected argument' <<<"$stderr"
}

@test "history: no session argument exits 2" {
    run --separate-stderr history
    [ "$status" -eq 2 ]
    [ -z "$output" ]
}

@test "history: no key exits 2 before any request" {
    run --separate-stderr env -u ANTHROPIC_API_KEY ASK_CLAUDE_REPLAY="$FIX/sessions/chat" "$BIN" agent history sesn_FIXTURE01
    [ "$status" -eq 2 ]
    grep -q 'ANTHROPIC_API_KEY' <<<"$stderr"
}
