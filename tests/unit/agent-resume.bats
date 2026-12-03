#!/usr/bin/env bats
load helpers

# `ask-claude agent resume <session> "prompt"`: one turn on that session and
# exit with the turn's status, as `agent "prompt"` is one shot on a new one.
# Without the prompt, resume is the chat (agent-chat.bats).

export ASK_CLAUDE_AGENT=agent_FIXTURE ASK_CLAUDE_ENVIRONMENT=env_FIXTURE
# stdin is a script the chat would act on: two sessions' worth of lines
resume() { printf '/new\nhi\n/quit\n' | ASK_CLAUDE_REPLAY="$FIX/sessions/$1" ASK_CLAUDE_REQUEST_LOG="$TMP/requests.jsonl" "$BIN" agent resume "${@:2}"; }
request() { sed -n "$1p" "$TMP/requests.jsonl"; }
requests() { wc -l < "$TMP/requests.jsonl" 2>/dev/null || echo 0; }

@test "resume turn: prints the reply and exits 0" {
    run --separate-stderr resume chat sesn_FIXTURE01 "again"
    [ "$status" -eq 0 ]
    [ "$output" = "pong" ]
}

@test "resume turn: one request, the prompt as a user.message on that session" {
    run --separate-stderr resume chat sesn_FIXTURE01 "again"
    [ "$status" -eq 0 ]
    [ "$(requests)" -eq 1 ]
    request 1 | jq -e '.events == [{"type":"user.message","content":[{"type":"text","text":"again"}]}]'
}

@test "resume turn: stdin is not read, so its lines start nothing" {
    run --separate-stderr resume chat sesn_FIXTURE01 "again"
    [ "$(requests)" -eq 1 ]
    refute grep -q 'new session' <<<"$stderr"
}

@test "resume turn: stderr has the usage line and none of the chat's lines" {
    run --separate-stderr resume chat sesn_FIXTURE01 "again"
    grep -qE '^\[sesn_FIXTURE01 in=[0-9]+ out=[0-9]+ ' <<<"$stderr"
    refute grep -q '^resuming' <<<"$stderr"
    refute grep -q '^you: ' <<<"$stderr"
    refute grep -q 'resume with' <<<"$stderr"
    refute grep -q '/quit exits' <<<"$stderr"
}

@test "resume turn: a prompt the chat would take as a command is text" {
    run --separate-stderr resume chat sesn_FIXTURE01 "/new"
    [ "$status" -eq 0 ]
    [ "$(requests)" -eq 1 ]
    request 1 | jq -e '.events[0].content[0].text == "/new"'
}

@test "resume turn: a refused events POST exits 1 with the API's message" {
    run --separate-stderr resume events-refused sesn_FIXTURE01 "again"
    [ "$status" -eq 1 ]
    grep -q 'is archived' <<<"$stderr"
    [ -z "$output" ]
}

@test "resume turn: a unique prefix of a session started here" {
    mkdir -p "$XDG_STATE_HOME/ask-claude/sessions"
    printf 'agent=agent_FIXTURE\n' > "$XDG_STATE_HOME/ask-claude/sessions/sesn_FIXTURE01"
    run --separate-stderr resume chat FIXTURE0 "again"
    [ "$status" -eq 0 ]
    [ "$output" = "pong" ]
}

@test "resume turn: an empty prompt is no prompt, the chat as before" {
    run --separate-stderr resume chat sesn_FIXTURE01 ""
    [ "$status" -eq 0 ]
    grep -q '^resuming sesn_FIXTURE01' <<<"$stderr"
    grep -q 'new session' <<<"$stderr"
}
