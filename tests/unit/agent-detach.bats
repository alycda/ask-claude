#!/usr/bin/env bats
load helpers

# `ask-claude agent --detach "prompt"`: create the session with the prompt,
# remember it, print its id, exit 0. The stream is never opened: the replay
# directory holds a create.json and no 1.sse, so a binary that reads the
# stream gets no response and the run fails.

export ASK_CLAUDE_AGENT=agent_FIXTURE ASK_CLAUDE_ENVIRONMENT=env_FIXTURE
detach() { ASK_CLAUDE_REPLAY="$FIX/sessions/detach" ASK_CLAUDE_REQUEST_LOG="$TMP/requests.jsonl" "$BIN" agent --detach "$@"; }
request() { sed -n "$1p" "$TMP/requests.jsonl"; }
STATE_DIR() { echo "$XDG_STATE_HOME/ask-claude"; }

@test "detach: prints the session id alone on stdout and exits 0" {
    run --separate-stderr detach "ping"
    [ "$status" -eq 0 ]
    [ "$output" = "sesn_FIXTURE01" ]
}

@test "detach: stderr is empty, there is no turn to report on" {
    run --separate-stderr detach "ping"
    [ "$status" -eq 0 ]
    [ -z "$stderr" ]
}

@test "detach: one request, the create body an attached run sends" {
    run --separate-stderr detach "ping"
    [ "$status" -eq 0 ]
    [ "$(wc -l < "$TMP/requests.jsonl")" -eq 1 ]
    request 1 | jq -S . > "$TMP/got.json"
    jq -S . "$FIX/agents/create-plain.json" > "$TMP/want.json"
    assert_golden "$TMP/want.json" "$TMP/got.json"
}

@test "detach: --budget reaches the create body" {
    run --separate-stderr detach --budget 250 "ping"
    [ "$status" -eq 0 ]
    request 1 | jq -e '.budget=={"type":"limit","max_list_cost":{"amount":"250","currency":"USD"}}'
}

@test "detach: the session is remembered, so resume and history take a prefix" {
    run --separate-stderr detach "ping"
    [ "$status" -eq 0 ]
    grep -q '^agent=agent_FIXTURE$' "$(STATE_DIR)/sessions/sesn_FIXTURE01"
}

@test "detach: no prompt exits 2 before any request, nobody is there to type one" {
    run --separate-stderr detach
    [ "$status" -eq 2 ]
    grep -q 'detach needs a prompt' <<<"$stderr"
    [ ! -e "$TMP/requests.jsonl" ]
}

@test "detach: --local-mcp exits 2 before any request, nobody would answer its tools" {
    run --separate-stderr detach --local-mcp 'true' "ping"
    [ "$status" -eq 2 ]
    grep -q 'detach' <<<"$stderr"
    grep -q 'local-mcp' <<<"$stderr"
    [ ! -e "$TMP/requests.jsonl" ]
}
