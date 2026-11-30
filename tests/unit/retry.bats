#!/usr/bin/env bats
load helpers

# Retry (docs/plan.md, phase 7): an error body that came before any `data:`
# line, whose error.type is overloaded_error, rate_limit_error or api_error,
# is sent again; nothing of the reply was printed, so the second send prints
# it once. Each test replays a directory, send N answered by N.sse, so a
# send too many meets a missing file and the request log counts every send.
# ASK_CLAUDE_RETRY_MS=0: the suite waits for nothing, and does not time the
# waits.

LOG() { echo "$XDG_STATE_HOME/ask-claude/events.jsonl"; }
history_file() { ls "$XDG_STATE_HOME"/ask-claude/*.json; }
requests() { wc -l <"$TMP/requests.jsonl"; }

# turns <file>...: $TMP/turns holding the files as 1.sse, 2.sse, ... in order
turns() {
    rm -rf "$TMP/turns" "$TMP/requests.jsonl" "$XDG_STATE_HOME"
    mkdir -p "$TMP/turns"
    local n=0 f
    for f in "$@"; do
        n=$((n + 1))
        cp "$f" "$TMP/turns/$n.sse"
    done
}

# send <args...>: the binary over $TMP/turns, every request logged, no wait
send() {
    ASK_CLAUDE_REPLAY="$TMP/turns" ASK_CLAUDE_REQUEST_LOG="$TMP/requests.jsonl" ASK_CLAUDE_RETRY_MS=0 "$BIN" "$@"
}

# error_body <type> <message>: an API error body of that type, its path
error_body() {
    printf '{"type":"error","error":{"type":"%s","message":"%s"}}' "$1" "$2" >"$TMP/$1.body"
    echo "$TMP/$1.body"
}

# mid_stream_error: text.sse cut before message_stop and ended by an
# overloaded error event, its path: its lines reach stdout before the error
mid_stream_error() {
    {
        sed '/^event: message_stop/,$d' "$FIX/sse/text.sse"
        printf 'event: error\ndata: {"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}\n\n'
    } >"$TMP/mid-stream.sse"
    echo "$TMP/mid-stream.sse"
}

# ---- retried ------------------------------------------------------------

@test "retry: a transient error body, then a reply, prints the reply once and keeps both turns" {
    local type body
    for type in overloaded_error rate_limit_error api_error; do
        body=$(error_body "$type" "try again")
        turns "$body" "$FIX/sse/text.sse"
        run --separate-stderr send "ping"
        [ "$status" -eq 0 ] || { echo "$type: exit $status: $stderr"; return 1; }
        [ "$output" = "pong" ]
        [ "$(requests)" -eq 2 ]
        [ "$(sed -n 1p "$TMP/requests.jsonl")" = "$(sed -n 2p "$TMP/requests.jsonl")" ]
        [ "$(grep -c '^\[retrying: ' <<<"$stderr")" -eq 1 ]
        grep -qxF "[retrying: $type, attempt 2 of 4]" <<<"$stderr"
        refute grep -q 'API error' <<<"$stderr"
        jq -e 'length==2 and .[0]=={"role":"user","content":"ping"} and .[1].content[0].text=="pong"' "$(history_file)"
    done
}

@test "retry: the recorded overloaded body is retried like any" {
    turns "$FIX/sse/overloaded.sse" "$FIX/sse/text.sse"
    run --separate-stderr send "ping"
    [ "$status" -eq 0 ]
    [ "$output" = "pong" ]
    grep -qxF '[retrying: overloaded_error, attempt 2 of 4]' <<<"$stderr"
}

@test "retry: after ASK_CLAUDE_RETRIES retries the last failure is the API error, exit 1, the turn dropped" {
    turns "$FIX/sse/overloaded.sse" "$FIX/sse/overloaded.sse" "$FIX/sse/overloaded.sse" "$FIX/sse/overloaded.sse" "$FIX/sse/text.sse"
    run --separate-stderr env ASK_CLAUDE_RETRIES=3 \
        ASK_CLAUDE_REPLAY="$TMP/turns" ASK_CLAUDE_REQUEST_LOG="$TMP/requests.jsonl" ASK_CLAUDE_RETRY_MS=0 "$BIN" "ping"
    [ "$status" -eq 1 ]
    [ "$(requests)" -eq 4 ]
    [ "$output" = "" ]
    [ "$(grep '^\[retrying: ' <<<"$stderr")" = "$(printf '%s\n' \
        '[retrying: overloaded_error, attempt 2 of 4]' \
        '[retrying: overloaded_error, attempt 3 of 4]' \
        '[retrying: overloaded_error, attempt 4 of 4]')" ]
    [ "$(tail -n 1 <<<"$stderr")" = "ask-claude: API error: Overloaded" ]
    [ "$(grep -c 'API error' <<<"$stderr")" -eq 1 ]
    [ "$(history_file 2>/dev/null | wc -l)" -eq 0 ]
}

@test "retry: ASK_CLAUDE_RETRIES=1 sends twice" {
    turns "$FIX/sse/overloaded.sse" "$FIX/sse/overloaded.sse" "$FIX/sse/text.sse"
    run --separate-stderr env ASK_CLAUDE_RETRIES=1 \
        ASK_CLAUDE_REPLAY="$TMP/turns" ASK_CLAUDE_REQUEST_LOG="$TMP/requests.jsonl" ASK_CLAUDE_RETRY_MS=0 "$BIN" "ping"
    [ "$status" -eq 1 ]
    [ "$(requests)" -eq 2 ]
    grep -qxF '[retrying: overloaded_error, attempt 2 of 2]' <<<"$stderr"
}

@test "retry: the event log has a line per attempt, in the same round" {
    turns "$FIX/sse/overloaded.sse" "$FIX/sse/text.sse"
    run --separate-stderr send "ping"
    [ "$status" -eq 0 ]
    [ "$(wc -l <"$(LOG)")" -eq 2 ]
    jq -se '.[0].error=="overloaded_error" and .[0].round==0 and .[1].error==null and .[1].round==0 and .[1].stop_reason=="end_turn"' "$(LOG)"
}

@test "retry: an ASK_CLAUDE_RETRIES or ASK_CLAUDE_RETRY_MS that is not a whole number exits 2 before any request" {
    local var v
    for var in ASK_CLAUDE_RETRIES ASK_CLAUDE_RETRY_MS; do
        for v in x -1 1.5 +1; do
            turns "$FIX/sse/text.sse"
            run --separate-stderr env "$var=$v" ASK_CLAUDE_REPLAY="$TMP/turns" ASK_CLAUDE_REQUEST_LOG="$TMP/requests.jsonl" "$BIN" "ping"
            [ "$status" -eq 2 ] || { echo "$var=$v: exit $status"; return 1; }
            grep -qF "$var" <<<"$stderr" || { echo "$var=$v: stderr does not name it: $stderr"; return 1; }
            [ ! -e "$TMP/requests.jsonl" ] || { echo "$var=$v: a request was sent"; return 1; }
        done
    done
}

# ---- not retried: green before the retry and after it -------------------

@test "retry: an error event inside a stream is not retried, its lines already printed" {
    turns "$(mid_stream_error)" "$FIX/sse/text.sse"
    run --separate-stderr send "ping"
    [ "$status" -eq 1 ]
    [ "$(requests)" -eq 1 ]
    [ "$output" = "pong" ]
    refute grep -q '^\[retrying: ' <<<"$stderr"
    [ "$(tail -n 1 <<<"$stderr")" = "ask-claude: API error: Overloaded" ]
}

@test "retry: an error that is not transient is not retried" {
    local body
    for body in "$FIX/sse/error.sse" "$(error_body invalid_request_error "bad")" "$(error_body authentication_error "bad key")"; do
        turns "$body" "$FIX/sse/text.sse"
        run --separate-stderr send "ping"
        [ "$status" -eq 1 ] || { echo "$body: exit $status"; return 1; }
        [ "$(requests)" -eq 1 ]
        refute grep -q '^\[retrying: ' <<<"$stderr"
    done
}

@test "retry: no response is not retried" {
    # no 1.sse: the first send gets no response; a second would get a reply
    turns "$FIX/sse/text.sse" "$FIX/sse/text.sse"
    rm "$TMP/turns/1.sse"
    run --separate-stderr send "ping"
    [ "$status" -eq 1 ]
    [ "$(requests)" -eq 1 ]
    grep -q 'no response' <<<"$stderr"
}

@test "retry: ASK_CLAUDE_RETRIES=0 sends once" {
    turns "$FIX/sse/overloaded.sse" "$FIX/sse/text.sse"
    run --separate-stderr env ASK_CLAUDE_RETRIES=0 \
        ASK_CLAUDE_REPLAY="$TMP/turns" ASK_CLAUDE_REQUEST_LOG="$TMP/requests.jsonl" ASK_CLAUDE_RETRY_MS=0 "$BIN" "ping"
    [ "$status" -eq 1 ]
    [ "$(requests)" -eq 1 ]
    [ "$(tail -n 1 <<<"$stderr")" = "ask-claude: API error: Overloaded" ]
}
