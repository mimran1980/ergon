# ── sample recipes ───────────────────────────────────────────────────────

# On a terminal: an embedded driver, SBE publishers and consumers over IPC and
# UDP, watched in `ergo-aeron-tools`'s terminal UI until you quit it. Otherwise a
# bounded smoke. `mode` picks the setup: `live`, or `archive` (the same, with a
# Java Aeron Archive recording every stream; JDK 17+). `write`, after the mode
# or in its place, opens the viewer with `--write` and lets the sample's own
# driver accept `driver terminate`; without it everything is read-only.
# Live SBE publish/subscribe sample in `ergo-aeron-tools`, optionally archived
run-sample mode="live" access="":
    #!/usr/bin/env bash
    set -euo pipefail
    mode="{{mode}}" access="{{access}}"
    # `write` first or last: `run-sample write`, `write archive`, `archive write`.
    if [ "$mode" = write ]; then mode="${access:-live}" access=write; fi
    case "$access" in
        "" | write) ;;
        *) echo "unknown argument '$access' (only: write)" >&2; exit 2 ;;
    esac
    # A new mode starts its own processes here and adds its flags to `view`.
    case "$mode" in
        live) ergo_features=tui; sample_features="" ;;
        archive) ergo_features=tui,archive; sample_features=archive; ./scripts/fetch-aeron-jars.sh ;;
        *) echo "unknown mode '$mode' (modes: live, archive; add write for write mode)" >&2; exit 2 ;;
    esac
    # Each step says what it is doing, so a slow one does not look like a hang.
    say() { echo "run-sample: $*" >&2; }
    say "building ergo-aeron-tools (a first build compiles Aeron and takes minutes)"
    cargo build -p ergo-aeron-tools --no-default-features --features "$ergo_features"
    say "building the sample"
    cargo build --manifest-path samples/exchange-example/Cargo.toml --example live --features "$sample_features"
    ergo="${CARGO_TARGET_DIR:-target}/debug/ergo-aeron-tools"
    live="${CARGO_TARGET_DIR:-samples/exchange-example/target}/debug/examples/live"
    run="$PWD/samples/exchange-example/target"
    mkdir -p "$run"
    dir="$run/aeron-live"
    log="$run/live.log"
    archive="$run/aeron-archive"
    archive_log="$run/archive.log"
    : >"$log" >"$archive_log"
    # Host checks before the sample starts, into the log. Advisory only: every
    # failure here is caught, so nothing stops or fails the sample. On a host
    # where ergon-tune does not apply (not Linux) the log says so.
    tune_log="$run/ergon-tune.log"
    : >"$tune_log"
    [ "$(uname -s)" = Linux ] \
        || echo "ergon-tune checks Linux hosts; this host is $(uname -s): its checks do not apply here." >>"$tune_log"
    say "building ergon-tune (host checks for the log)"
    if cargo build -p ergon-tune; then
        "${CARGO_TARGET_DIR:-target}/debug/ergon-tune" >>"$tune_log" 2>&1 \
            || echo "ergon-tune exited $? (advisory only; the sample runs regardless)" >>"$tune_log"
    else
        echo "ergon-tune did not build (advisory only; the sample runs regardless)" >>"$tune_log"
    fi
    warn=$(sed -n 's/^summary: \([0-9][0-9]*\) warnings,.*/\1/p' "$tune_log" | tail -n 1)
    if [ -z "$warn" ] || [ "$warn" = 0 ]; then
        say "ergon-tune report: $tune_log"
    else
        say "ergon-tune report: $tune_log ($warn warnings)"
    fi
    pid="" jvm=""
    # TERM, then KILL after 10 s. Returns the exit status. Clear the variable
    # afterwards, so a reaped PID is never signalled again.
    stop_one() {
        kill "$1" 2>/dev/null || true
        for _ in $(seq 100); do kill -0 "$1" 2>/dev/null || break; sleep 0.1; done
        kill -9 "$1" 2>/dev/null || true
        wait "$1" 2>/dev/null
    }
    # The sample first: it joins its archive query thread, so the archive must still
    # answer. A second Ctrl-C must not cut this short.
    stop() {
        trap '' INT TERM HUP
        [ -z "$jvm$pid" ] || say "stopping"
        [ -z "$pid" ] || stop_one "$pid" || true
        [ -z "$jvm" ] || stop_one "$jvm" || true
        jvm="" pid=""
    }
    trap stop EXIT
    trap 'exit 130' INT TERM HUP
    # Wait up to 30 s for a line of the sample's log.
    await() {
        say "waiting for $2 (up to 30 s; log: $log)"
        for i in $(seq 300); do
            grep -q "$1" "$log" && return
            kill -0 "$pid" 2>/dev/null || break
            [ -z "$jvm" ] || kill -0 "$jvm" 2>/dev/null || break
            [ $((i % 50)) -ne 0 ] || say "still waiting for $2, $((i / 10)) s; last line: $(tail -n 1 "$log")"
            sleep 0.1
        done
        grep -q "$1" "$log" && return
        stop
        echo "sample did not become ready:" >&2
        cat "$log" >&2
        [ "$mode" != archive ] || cat "$archive_log" >&2
        exit 1
    }
    say "starting the media driver, publishers and consumers"
    "$live" "$dir" ${access:+--allow-terminate} >"$log" 2>&1 &
    pid=$!
    view=(--aeron-dir "$dir" --schema samples/exchange-example/schemas/normalized-app.xml
        --schema sbe/tests/fixtures/schemas/car.xml --interpret --no-history)
    if [ "$mode" = archive ]; then
        # Started once the driver is up; the sample waits for it, then records.
        await '^driver ' 'the media driver'
        say "starting the Java Aeron Archive"
        version=$(sed -n 's/^aeron=//p' .upstream-pins)
        # Replaces the previous run's recordings.
        "${JAVA_HOME:+$JAVA_HOME/bin/}java" -Xmx128m -XX:+UseSerialGC \
            --add-exports java.base/jdk.internal.misc=ALL-UNNAMED \
            -cp "target/aeron-jars/$version/aeron-all-$version.jar" \
            -Daeron.dir="$dir" \
            -Daeron.archive.dir="$archive" \
            -Daeron.archive.dir.delete.on.start=true \
            -Daeron.archive.control.channel.enabled=false \
            -Daeron.archive.control.response.channel=aeron:ipc \
            -Daeron.archive.replication.channel='aeron:udp?endpoint=localhost:0' \
            -Daeron.archive.recording.events.enabled=true \
            -Daeron.archive.recording.events.channel='aeron:ipc?alias=recording-events' \
            -Daeron.archive.threading.mode=SHARED \
            -Daeron.archive.idle.strategy=org.agrona.concurrent.SleepingMillisIdleStrategy \
            io.aeron.archive.Archive >"$archive_log" 2>&1 &
        jvm=$!
        view+=(--control aeron:ipc --archive-dir "$archive")
    fi
    await '^ready' 'every consumer to receive 20 messages'
    say "ready"
    if [ -t 0 ] && [ -t 1 ]; then
        say "opening the viewer (q quits and stops the sample)"
        # Opens on the Streams tab: each stream's clients and last message.
        # Write actions are logged beside the sample's other output.
        "$ergo" "${view[@]}" ${access:+--write --action-log "$run/actions.log"} --tab streams
    else
        "$ergo" "${view[@]}" --format table streams | tee "$run/streams.txt"
        # One decoded message of every session of the sample's streams (two publish
        # on 1001; the archive's own streams come below).
        sessions=0
        while read -r stream session; do
            "$ergo" "${view[@]}" --format compact messages \
                --stream "$stream" --session="$session" >"$run/messages.txt"
            echo "stream $stream session $session: $(head -n 1 "$run/messages.txt" | cut -c1-300)"
            grep -qE '<Exact (Trade|L2Book) |Exact Car ' "$run/messages.txt"
            sessions=$((sessions + 1))
        done < <(awk '$1 ~ /^100[1234]$/ { print $1, $2 }' "$run/streams.txt")
        [ "$sessions" -eq 5 ] || { echo "expected 5 sessions, saw $sessions" >&2; exit 1; }
        if [ "$mode" = archive ]; then
            # The archive's own streams: a decoded request, response and
            # recording event, each followed for a few seconds as they come.
            # An idle session (a client that has asked nothing lately) is passed over.
            archived() {
                local stream=$1 want=$2 session follower
                while read -r session; do
                    "$ergo" "${view[@]}" --format compact messages --follow \
                        --stream "$stream" --session="$session" >"$run/archive-$stream.txt" &
                    follower=$!
                    sleep 3
                    kill "$follower" 2>/dev/null || true
                    wait "$follower" || true
                    if grep -E "$want" "$run/archive-$stream.txt" >"$run/archive-match.txt"; then
                        echo "stream $stream session $session: $(head -n 1 "$run/archive-match.txt" | cut -c1-300)"
                        return 0
                    fi
                done < <(awk -v s="$stream" '$1 == s { print $2 }' "$run/streams.txt")
                echo "no message matching '$want' on stream $stream" >&2
                return 1
            }
            archived 10 'io\.aeron\.archive\.codecs\] Exact MaxRecordedPositionRequest'
            archived 20 'io\.aeron\.archive\.codecs\] Exact ControlResponse'
            archived 30 'io\.aeron\.archive\.codecs\] Exact Recording(Started|Progress)'
            # One recording per session, each replayed and decoded.
            "$ergo" "${view[@]}" --format table recordings | tee "$run/recordings.txt"
            recordings=0
            while read -r id; do
                "$ergo" "${view[@]}" --format compact replay "$id" >"$run/replay.txt"
                echo "replay $id: $(wc -l <"$run/replay.txt" | tr -d ' ') messages, first: $(head -n 1 "$run/replay.txt" | cut -c1-300)"
                grep -qE '<Exact (Trade|L2Book) |Exact Car ' "$run/replay.txt"
                recordings=$((recordings + 1))
            done < <(awk '$1 ~ /^[0-9]+$/ { print $1 }' "$run/recordings.txt")
            [ "$recordings" -eq 5 ] || { echo "expected 5 recordings, saw $recordings" >&2; exit 1; }
        fi
        status=0
        if [ -n "$access" ]; then
            # Write mode's one action, on this run's own driver, with the archive
            # (if any) still running: the sample must end by itself, cleanly.
            json=$("$ergo" "${view[@]}" --format json driver)
            token="$(sed -n 's/.*"pid":\([0-9]*\).*/\1/p' <<<"$json")@$(sed -n 's/.*"start_ms":\([0-9]*\).*/\1/p' <<<"$json")"
            # A failure here still prints the sample's log below.
            "$ergo" "${view[@]}" --write --action-log "$run/actions.log" driver terminate --confirm "$token" --wait 5000 || status=1
            for _ in $(seq 100); do kill -0 "$pid" 2>/dev/null || break; sleep 0.1; done
            if kill -0 "$pid" 2>/dev/null; then
                echo "the sample outlived the terminate request" >&2
                status=1
            else
                wait "$pid" || status=$?
                pid=""
            fi
            grep -q '^stopping on a driver terminate request' "$log" || status=1
        fi
        # The sample exits non-zero unless it decoded everything it published.
        [ -z "$pid" ] || stop_one "$pid" || status=$?
        pid=""
        [ -z "$jvm" ] || stop_one "$jvm" || true
        jvm=""
        cat "$log"
        exit "$status"
    fi

# Sample IPC tests (embedded Aeron driver — no external services).
test-ipc:
    cd samples/exchange-example && cargo test -- --test-threads=1

# HA cluster sample: offline try_claim + never-stale book proofs.
samples-cluster-ha:
    @echo "=== cluster-ha-orderbook offline pipeline (try_claim path + stale-book) ==="
    cd samples/cluster-ha-orderbook && cargo test --lib --test ha_offline_pipeline -- --test-threads=1

# Multi-node Java kill-leader never-stale book (needs Aeron jars + Java).
samples-cluster-ha-kill-leader:
    cd samples/cluster-ha-orderbook && cargo test --features test-harness --test ha_kill_leader -- --test-threads=1 --nocapture
