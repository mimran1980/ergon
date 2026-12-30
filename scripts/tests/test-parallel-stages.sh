#!/usr/bin/env bash
# Run the real test graph with a recording shell instead of Cargo and Java.
set -euo pipefail

if [[ $# -eq 1 ]]; then
    stage=
    case "$1" in
        'cargo test -p ergo-sbe -p ergo-sbe-benchmarks --all-features')
            stage=workspace ;;
        'cd samples/exchange-example && cargo test -- --test-threads=1') touch "$log/samples" ;;
        'cd samples/l3-book && cargo bench --no-run') stage=benches ;;
        'just fetch-aeron-jars') touch "$log/java" ;;
    esac
    if [[ -n ${stage:-} ]]; then
        # Neither side can finish before the other starts, in either order.
        touch "$log/$stage"
        until [[ -f $log/workspace && -f $log/samples && -f $log/benches ]]; do
            (( SECONDS < 4 )) || { echo "samples and benches did not overlap workspace" >&2; exit 1; }
            sleep 0.02
        done
        [[ $failure != "$stage" ]]
    fi
    exit 0
fi

cd "$(dirname "$0")/../.."
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
export log failure
for failure in none workspace benches; do
    log=$tmp/$failure
    mkdir "$log"
    if just --jobs 2 --shell bash --shell-arg scripts/tests/test-parallel-stages.sh test >"$log/out" 2>&1; then
        [[ $failure == none && -f $log/workspace && -f $log/java ]] || exit 1
    else
        [[ $failure != none && -f $log/$failure && ! -f $log/java ]] || { cat "$log/out" >&2; exit 1; }
    fi
done
echo "test-parallel-stages: PASS"
