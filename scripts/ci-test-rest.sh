#!/usr/bin/env bash
# CI's `test` job, everything but ergo-sbe's integration test binaries (those
# run in scripts/ci-test-shard.sh): the reference and golden checks, ergo-sbe's
# lib tests, the rest of the workspace, the cluster crate and the doc tests.
set -euo pipefail
cd "$(dirname "$0")/.."

./scripts/regenerate-sbe-tool-reference.sh --check
bash scripts/tests/test-sbe-inspect-json-reference.sh
./scripts/regenerate-sbe-inspect-json-reference.sh --check
./scripts/regenerate-golden.sh --check
./scripts/regenerate-codegen-matrix-fixture.py --check
cargo test -p ergo-sbe --all-features --lib
# Without default features every ergo-sbe test target must still build, and the
# unit tests and domain_objects_test, whose cases differ by feature, also run.
cargo test -p ergo-sbe --no-default-features --no-run
cargo test -p ergo-sbe --no-default-features --lib --test domain_objects_test
cargo test --workspace --all-features \
    --exclude ergo-sbe --exclude ergo-aeron-cluster --exclude ergo-aeron-cluster-test-harness \
    --exclude ergo-aeron-tools \
    -- --test-threads=2
# ergo-aeron-tools in its two forms, as `just check-aeron-tools` and
# `just check-aeron-tools-no-archive` run them: a workspace `--all-features` run
# would never test the build without the archive control reader.
cargo test -p ergo-aeron-tools -- --test-threads=1
cargo test -p ergo-aeron-tools --no-default-features --features cli,tui -- --test-threads=1
# The library with no feature at all (`just check-aeron-tools-core`).
cargo test -p ergo-aeron-tools --lib --no-default-features -- --test-threads=1
cargo test -p ergo-aeron-cluster -- --test-threads=1
cargo test --doc --workspace --exclude ergo-aeron-cluster --exclude ergo-aeron-cluster-test-harness
