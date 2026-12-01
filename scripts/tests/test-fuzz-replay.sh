#!/usr/bin/env bash
# run-fuzz-replay.sh must fuzz every target on a temporary copy of its corpus,
# never on the tracked corpus trees under sbe/fuzz/corpus, so a run cannot add
# files to them; a fuzzer that crashes must still fail the run, and every
# temporary copy must be removed afterwards.
#
# Uses a fake `cargo` (no nightly, no libFuzzer) and a tiny throwaway corpus
# pointed at via FUZZ_CORPUS_ROOT, so the real thousands-of-seed corpus is
# never copied and nothing here needs nightly.
set -euo pipefail

repo_root=$(cd "$(dirname "$0")/../.." && pwd)
replay="$repo_root/scripts/run-fuzz-replay.sh"
fixture=$(mktemp -d)
trap 'rm -rf "$fixture"' EXIT

targets=(generated_verify nested_group_decode bulk_decode flat_group_decode
    any_message_frame_cursor schema_parse)

corpus="$fixture/corpus"
for t in "${targets[@]}"; do
    mkdir -p "$corpus/$t"
    printf 'seed-%s\n' "$t" > "$corpus/$t/seed"
done

bin="$fixture/bin"
mkdir -p "$bin"
cat > "$bin/cargo" <<'EOF'
#!/usr/bin/env bash
# Fake cargo: no nightly, no libFuzzer. It records the corpus directory a fuzz
# target is run against and writes a new entry into it (as libFuzzer adds a
# corpus file), then exits 0 (or FAKE_FUZZ_EXIT). With no corpus argument it
# falls back to FUZZ_CORPUS_ROOT/<target>, the in-place corpus a broken script
# would leave the fuzzer to write into.
set -euo pipefail
if [ "${1:-}" = "+nightly" ] && [ "${2:-}" = "fuzz" ] && [ "${3:-}" = "run" ]; then
    target="${4:?}"
    if [ -n "${5:-}" ] && [ "$5" != "--" ]; then
        corpus="$5"
    else
        corpus="${FUZZ_CORPUS_ROOT:?}/$target"
    fi
    [ -n "${FAKE_LOG:-}" ] && printf '%s\n' "$corpus" >> "$FAKE_LOG"
    printf 'new-entry-%s\n' "$target" > "$corpus/new-entry-$target"
    exit "${FAKE_FUZZ_EXIT:-0}"
fi
exit 0
EOF
chmod +x "$bin/cargo"

corpus_hash() {
    (cd "$corpus" && find . -type f | sort | xargs shasum -a 256) \
        | shasum -a 256 | awk '{print $1}'
}

# (1) + (3): a passing run writes new corpus entries only into a temporary
# copy, leaving the tracked corpus tree byte-identical, and removes the copy.
tmp="$fixture/tmp"
mkdir -p "$tmp"
log="$fixture/run-pass.log"
before=$(corpus_hash)
if FUZZ_CORPUS_ROOT="$corpus" TMPDIR="$tmp" FAKE_FUZZ_EXIT=0 FAKE_LOG="$log" \
        PATH="$bin:$PATH" "$replay" >"$fixture/pass.out" 2>&1; then
    :
else
    echo "expected a passing fake fuzzer to exit 0" >&2
    cat "$fixture/pass.out" >&2
    exit 1
fi
[ "$(corpus_hash)" = "$before" ] \
    || { echo "tracked corpus tree changed" >&2; exit 1; }
[ "$(wc -l < "$log" | tr -d ' ')" = "${#targets[@]}" ] \
    || { echo "fake fuzzer ran ${#targets[@]} targets but logged $(wc -l < "$log" | tr -d ' ') corpora" >&2; cat "$log" >&2; exit 1; }
while IFS= read -r p; do
    case "$p" in
        "$tmp/"*) ;;
        *) echo "fuzzer ran against a non-temporary corpus: $p" >&2; exit 1 ;;
    esac
done < "$log"
[ -z "$(ls -A "$tmp")" ] \
    || { echo "temporary copy not removed: $(ls -A "$tmp")" >&2; exit 1; }

# (2): a fuzzer that crashes fails the run, and the copy is still removed.
tmp2="$fixture/tmp2"
mkdir -p "$tmp2"
if FUZZ_CORPUS_ROOT="$corpus" TMPDIR="$tmp2" FAKE_FUZZ_EXIT=1 FAKE_LOG="$fixture/run-fail.log" \
        PATH="$bin:$PATH" "$replay" >"$fixture/fail.out" 2>&1; then
    echo "expected a crashing fake fuzzer to fail the run" >&2
    cat "$fixture/fail.out" >&2
    exit 1
fi
[ -z "$(ls -A "$tmp2")" ] \
    || { echo "temporary copy not removed after a crash: $(ls -A "$tmp2")" >&2; exit 1; }

echo "test-fuzz-replay: PASS"
