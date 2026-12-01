#!/usr/bin/env bash
# Fuzz corpus replay for `just test-all` and the release: every libFuzzer
# target replays its corpus, then fuzzes for 30 s.
#
# One `cargo fuzz build` compiles every target with the flags `cargo fuzz run`
# uses, then the six targets run at the same time (each libFuzzer process is
# single-threaded). Each keeps its own corpus and artifact directory and its
# full 30 s budget; any failing target fails the run (scripts/run-parallel.sh).
#
# The corpus directories under sbe/fuzz/corpus are tracked, so fuzzing in
# place would add new entries to a tracked tree. Each target fuzzes on a
# temporary copy of its corpus instead, made in the OS temp dir and removed by
# a trap on every exit; the tracked seeds are never written to.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
targets=(
    generated_verify
    nested_group_decode
    bulk_decode
    flat_group_decode
    any_message_frame_cursor
    schema_parse
)
corpus_root="${FUZZ_CORPUS_ROOT:-$root/sbe/fuzz/corpus}"

cd "$root/sbe/fuzz"
cargo +nightly fuzz build

tmp_root="$(mktemp -d "${TMPDIR:-/tmp}/ergon-fuzz-replay.XXXXXX")"
trap 'rm -rf "$tmp_root"' EXIT

commands=()
for target in "${targets[@]}"; do
    cp -R "$corpus_root/$target" "$tmp_root/"
    commands+=("cargo +nightly fuzz run $target \"$tmp_root/$target\" -- -max_total_time=30")
done

bash "$root/scripts/run-parallel.sh" "${commands[@]}"
