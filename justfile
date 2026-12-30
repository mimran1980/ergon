# ergon — reproducible workspace gates
#
# `ergo-aeron-cluster-test-harness` is a workspace member excluded from
# `--all-features` because it compiles the Java ClusterLauncher. Product
# `ergo-aeron-cluster` has no advertised extra features.
#
# Samples are standalone packages, not workspace members.

import 'just/samples.just'
import 'just/aeron.just'
import 'just/housekeeping.just'
import 'just/book.just'
import 'just/nri.just'

# Default: list available commands.
[private]
default:
    @just --list

# ── build ─────────────────────────────────────────────────────────────────

# Compile product workspace + sample harnesses, then check that ergo-aeron,
# .upstream-pins and any fetched jars are one Aeron release (no tests, no Java jars).
build:
    cargo build --workspace --all-features --exclude ergo-aeron-cluster-test-harness
    cargo build -p ergo-aeron-cluster
    cd samples/exchange-example && cargo build
    cd samples/cluster-ha-orderbook && cargo build
    cd samples/cluster-rfq && cargo build
    # Last, so cargo has fetched the Aeron sources the offline check reads.
    ./scripts/check-aeron-version.sh

# ── check ─────────────────────────────────────────────────────────────────

# Enforce test ownership and prove the policy checker catches every bypass.
#
# The scripts are independent (each works in its own mktemp directory), so they
# run at the same time; every one runs to the end and any failure fails the recipe.
policy:
    bash scripts/run-parallel.sh \
        'bash scripts/tests/test-parallel-stages.sh' \
        'bash scripts/tests/test-test-policy.sh' \
        'bash scripts/tests/test-quality-ratchets.sh' \
        'bash scripts/tests/test-repository-hygiene.sh' \
        'bash scripts/tests/test-packaged-cluster-features.sh' \
        'bash scripts/tests/test-bench-historic.sh' \
        'bash scripts/tests/test-bench-ab.sh' \
        'bash scripts/tests/test-bench-claim.sh' \
        'bash scripts/tests/test-stale-deny-ignores.sh' \
        'bash scripts/tests/test-ignored-locks.sh' \
        'bash scripts/tests/test-no-grep-q-pipefail.sh' \
        'bash scripts/tests/test-cluster-ergo-sbe-features.sh' \
        'bash scripts/tests/test-aeron-tools-core.sh' \
        'bash scripts/tests/test-book-content.sh' \
        'bash scripts/tests/test-k8s-ergo-aeron-tools.sh' \
        'bash scripts/tests/test-book-anim.sh' \
        'bash scripts/tests/test-book-diagrams.sh' \
        'python3 -I scripts/tests/test-performance-page.py' \
        'bash scripts/tests/test-rerun-if-changed.sh' \
        'bash scripts/tests/test-aeron-version.sh' \
        'bash scripts/tests/test-fetch-aeron-jars.sh' \
        'bash scripts/tests/test-publish-set.sh' \
        'bash scripts/tests/test-release-on-main.sh' \
        'bash scripts/tests/test-workflow-paths.sh' \
        'bash scripts/tests/test-homebrew-formulae.sh' \
        'bash scripts/tests/test-ergo-aeron-tools-release-pins.sh' \
        'bash scripts/tests/test-fix-sbe-conformance-pin.sh' \
        'bash scripts/tests/test-fuzz-replay.sh' \
        'bash scripts/tests/test-no-secrets.sh' \
        'bash scripts/tests/test-literal-buffers.sh' \
        './scripts/check-no-secrets.sh' \
        './scripts/check-literal-buffers.sh' \
        './scripts/check-book-diagrams.sh' \
        './scripts/check-test-policy.sh' \
        './scripts/check-mutation-config.sh' \
        './scripts/check-stale-deny-ignores.sh' \
        './scripts/check-ignored-locks.sh' \
        './scripts/check-cluster-ergo-sbe-features.sh' \
        './scripts/check-aeron-tools-core.sh' \
        './scripts/check-rerun-if-changed.sh' \
        './scripts/check-publish-set.sh' \
        './scripts/check-workflow-paths.sh'

# Every cheap correctness gate in one pass — the ones that otherwise only run
# inside `just release`.
#
# Why this exists: four gates were found broken in one sitting (2026-08), three
# of them already broken on main. Each is reachable only from a ~2h release that
# nobody completes, so breakage accumulated invisibly:
#   - package-bench-artifacts read the run-manifest at the wrong path and could
#     NEVER pass; its own self-test asserted the same wrong path
#   - check-book-fences had a stale allowlist and 4 undocumented ignore fences
#   - the sbe-tool benchmark comparators had drifted from upstream
#   - cargo mutants' baseline failed because cap_lints silenced a deny-lint fixture
#
# Run this before starting a release. It takes minutes, not hours, and every
# entry either passes or tells you exactly what drifted.
# Every cheap release gate in one pass: run before `just release`
preflight:
    # First, before any build: a stale gitignored sample/fuzz/miri lock fails
    # only locally (CI resolves them fresh) and costs a long rerun.
    ./scripts/check-ignored-locks.sh
    # The changelog's top section: short lines, bullets of at most two lines.
    ./scripts/check-changelog.sh
    # Cheapest gate, and one that actually bit: the 0.1.17 release aborted at
    # step 2/8 on sample-crate fmt drift that had been sitting on the branch.
    # `cargo fmt --all` does NOT reach samples/exchange-example — it is a
    # separate workspace, so it needs its own invocation (same as `just fmt`).
    @echo "=== formatting ==="
    cargo fmt --all --check
    cd samples/exchange-example && cargo fmt --check
    @echo "=== clippy (same workspace set as CI) ==="
    cargo clippy --workspace --all-targets --all-features --exclude ergo-aeron-cluster-test-harness -- -D warnings
    cargo clippy -p ergo-aeron-cluster --all-targets -- -D warnings
    # Both used to fail only inside the release (0.1.46: a new RUSTSEC advisory
    # and a private rustdoc link, two extra full release runs). Same commands as CI.
    @echo "=== supply chain and strict rustdoc (as CI and the release) ==="
    cargo deny check
    cargo audit
    just check-strict-docs
    # check-aeron-version.sh reads every package in Cargo.lock with
    # `cargo metadata --offline`, but builds download only the host target's
    # crates, so fetch every target's crates first (r-efi et al.).
    cargo fetch --locked
    # The rest are independent (own mktemp directories; cargo's lock orders the
    # ones that build; the sbe-tool checks share one Gradle project, and
    # test-generated-public-api.sh plants a change in api/generated/car_lean.txt
    # that check-generated-public-api.sh reads, so each group stays in one
    # command), so they run at the same time. Each runs to the end, its
    # output is printed whole, and any failure fails the recipe.
    @echo "=== policy self-tests, repository + docs, generated artifacts, config ==="
    bash scripts/run-parallel.sh \
        'bash scripts/tests/test-test-policy.sh' \
        'bash scripts/tests/test-quality-ratchets.sh' \
        'bash scripts/tests/test-repository-hygiene.sh' \
        'bash scripts/tests/test-instruction-probe-pairs.sh' \
        'bash scripts/tests/test-instruction-ceilings.sh' \
        'bash scripts/tests/test-packaged-cluster-features.sh' \
        'bash scripts/tests/test-bench-historic.sh' \
        'bash scripts/tests/test-bench-ab.sh' \
        'bash scripts/tests/test-stale-deny-ignores.sh' \
        'bash scripts/tests/test-ignored-locks.sh' \
        'bash scripts/tests/test-no-grep-q-pipefail.sh' \
        'bash scripts/tests/test-cluster-ergo-sbe-features.sh' \
        'bash scripts/tests/test-book-content.sh' \
        'bash scripts/tests/test-k8s-ergo-aeron-tools.sh' \
        'bash scripts/tests/test-book-anim.sh' \
        'bash scripts/tests/test-book-diagrams.sh' \
        'python3 -I scripts/tests/test-performance-page.py' \
        'bash scripts/tests/test-rerun-if-changed.sh' \
        'bash scripts/tests/test-aeron-version.sh' \
        'bash scripts/tests/test-fetch-aeron-jars.sh' \
        'bash scripts/tests/test-publish-set.sh' \
        'bash scripts/tests/test-release-on-main.sh' \
        'bash scripts/tests/test-workflow-paths.sh' \
        'bash scripts/tests/test-homebrew-formulae.sh' \
        'bash scripts/tests/test-ergo-aeron-tools-release-pins.sh' \
        'bash scripts/tests/test-fix-sbe-conformance-pin.sh' \
        'bash scripts/test-package-bench-artifacts.sh' \
        'bash scripts/tests/test-no-secrets.sh' \
        './scripts/check-no-secrets.sh' \
        './scripts/check-repository-hygiene.sh' \
        './scripts/check-book-fences.sh' \
        './scripts/check-book-content.sh' \
        './scripts/check-book-anim.py' \
        './scripts/check-book-diagrams.sh' \
        'python3 -I scripts/generate-performance-page.py --check' \
        'bash scripts/tests/test-generated-public-api.sh && ./scripts/check-generated-public-api.sh' \
        'bash scripts/check-packaged-cluster-features.sh --list' \
        './scripts/regenerate-golden.sh --check' \
        'python3 -I scripts/generate-speed-snippets.py --check && python3 -I scripts/tests/test-speed-snippets.py' \
        './scripts/regenerate-sbe-tool-reference.sh --check && ./scripts/regenerate-sbe-benchmark-reference.sh --check && bash scripts/tests/test-sbe-inspect-json-reference.sh && ./scripts/regenerate-sbe-inspect-json-reference.sh --check' \
        './scripts/regenerate-codegen-matrix-fixture.py --check' \
        './scripts/check-mutation-config.sh' \
        './scripts/check-stale-deny-ignores.sh' \
        './scripts/check-cluster-ergo-sbe-features.sh' \
        './scripts/check-rerun-if-changed.sh' \
        './scripts/check-aeron-version.sh' \
        './scripts/check-publish-set.sh' \
        './scripts/check-workflow-paths.sh'
    @echo ""
    @echo "audit: all cheap gates pass"

# ergo-aeron-tools with default features. Aeron is linked in (ergo-aeron is
# static only). No Java archive: the archive tests that need one are
# `just test-aeron-tools-archive`.
check-aeron-tools:
    cargo clippy -p ergo-aeron-tools --all-targets -- -D warnings
    cargo test -p ergo-aeron-tools -- --test-threads=1

# ergo-aeron-tools without the archive control reader (`--no-default-features
# --features cli,tui`). The commands that need the reader must say so instead.
check-aeron-tools-no-archive:
    cargo clippy -p ergo-aeron-tools --all-targets --no-default-features --features cli,tui -- -D warnings
    cargo test -p ergo-aeron-tools --no-default-features --features cli,tui -- --test-threads=1

# ergo-aeron-tools as a library with no feature at all (`--no-default-features`:
# no `cli`, `tui` or `archive`). The integration tests drive the
# command line, so only the library's own tests run.
check-aeron-tools-core:
    cargo clippy -p ergo-aeron-tools --lib --no-default-features -- -D warnings
    cargo test -p ergo-aeron-tools --lib --no-default-features -- --test-threads=1

# ergo-aeron-tools against a real Java Aeron Archive (`java-tests/`): the
# online reader sends read requests only and changes no file, and the stored
# `ArchiveTool` outputs the offline reader is held to are still Java's.
# Fetches the Aeron release jars (AERON_ALL_JAR overrides the one run); needs a
# JDK 17 or newer and unzip. Each test starts and stops its own archive.
test-aeron-tools-archive: fetch-aeron-jars
    cargo test -p ergo-aeron-tools --features java-tests --test archive_java -- --test-threads=1

# Full local check: hygiene, format, clippy, tests (no Aeron jars).
# ergo-aeron-tools runs in its default form only.
check-local: policy
    ./scripts/check-repository-hygiene.sh
    cargo fmt --all --check
    cargo clippy --workspace --all-targets --all-features --exclude ergo-aeron-cluster-test-harness --exclude ergo-aeron-tools -- -D warnings
    cargo clippy -p ergo-aeron-cluster --all-targets -- -D warnings
    # ergo-sbe and its benchmarks crate run tests in parallel (scratch crates
    # compile outside cargo's lock: sbe/tests/common/scratch.rs); the rest keep one thread.
    cargo test -p ergo-sbe -p ergo-sbe-benchmarks --all-features
    cargo test --workspace --all-features --exclude ergo-sbe --exclude ergo-sbe-benchmarks --exclude ergo-aeron-cluster --exclude ergo-aeron-cluster-test-harness --exclude ergo-aeron-tools -- --test-threads=1
    # runs the cluster doctests too — no separate `--doc` pass needed
    cargo test -p ergo-aeron-cluster -- --test-threads=1
    just check-aeron-tools
    cd samples/exchange-example && cargo fmt --check
    cd samples/exchange-example && cargo clippy --all-targets --all-features -- -D warnings
    cd samples/exchange-example && cargo test -- --test-threads=1
    cd samples/cluster-ha-orderbook && cargo fmt --check
    cd samples/cluster-ha-orderbook && cargo clippy --all-targets -- -D warnings
    cd samples/cluster-ha-orderbook && cargo test --lib --test ha_offline_pipeline -- --test-threads=1
    cd samples/cluster-rfq && cargo fmt --check
    cd samples/cluster-rfq && cargo clippy --all-targets -- -D warnings

# Product-only gate: fmt, clippy, and tests for ergo-sbe and ergo-aeron-cluster only (the other published crates are in check-local and test).
check-products: policy
    ./scripts/regenerate-golden.sh --check
    cargo fmt --all --check
    cargo clippy -p ergo-sbe --all-targets --all-features -- -D warnings
    cargo clippy -p ergo-aeron-cluster --all-targets -- -D warnings
    ./scripts/regenerate-sbe-tool-reference.sh --check
    cargo check --manifest-path sbe/fuzz/Cargo.toml --bins
    cargo test --manifest-path sbe/miri-fixtures/Cargo.toml
    # runs the ergo-sbe doctests and docs_validation_test too
    cargo test -p ergo-sbe --all-features
    RUSTDOCFLAGS='-D warnings' cargo doc -p ergo-sbe --all-features --no-deps
    # runs the cluster doctests too — no separate `--doc` pass needed
    cargo test -p ergo-aeron-cluster -- --test-threads=1
    RUSTDOCFLAGS='-D warnings' cargo doc -p ergo-aeron-cluster --no-deps
    ./scripts/check-book-fences.sh

# Strict rustdoc of the two tool crates (preflight, CI and the release run this
# one recipe). It ran only inside the release until 0.1.46, whose third run
# stopped on a doc link to a private item that `just test` and CI never built.
# Strict rustdoc of the two tool crates
check-strict-docs:
    RUSTDOCFLAGS='-D warnings' cargo doc -p ergo-sbe-inspect -p ergo-aeron-tools --features ergo-sbe-inspect/http,ergo-aeron-tools/http --no-deps

# Strict rustdoc for a *generated consumer*. Crate-only rustdoc never sees the
# generated flyweight API, which is the artifact users actually read, so a
# broken intra-doc link or a link to a type the generator does not emit can only
# be caught here.
# Strict rustdoc of a generated consumer crate
check-generated-rustdoc:
    RUSTDOCFLAGS='-D warnings -D rustdoc::broken_intra_doc_links' cargo doc --manifest-path samples/sbe-feature-tour/Cargo.toml --no-deps

# Verify that all public structs/enums in the generated golden have doc comments.
# Uses syn-based parsing (see sbe/tests/generated_docs_test.rs).
# Every public struct and enum in the generated golden has a doc comment
check-generated-docs:
    cargo test -p ergo-sbe --test generated_docs_test --all-features -- --test-threads=1

# Sample crates gate (unpublished).
check-samples: policy check-generated-rustdoc
    cd samples/exchange-example && cargo clippy --all-targets --all-features -- -D warnings
    cd samples/exchange-example && cargo test -- --test-threads=1
    cd samples/cluster-ha-orderbook && cargo clippy --all-targets -- -D warnings
    cd samples/cluster-ha-orderbook && cargo test --lib --test ha_offline_pipeline -- --test-threads=1
    cd samples/cluster-rfq && cargo clippy --all-targets -- -D warnings

# Pre-release check: comprehensive suite + coverage + bench compile + dry-run publish.
release-check: test _release-check-extras
    @echo "release-check: product crates pass, benches compile, dry-run publishes OK"

# What release-check adds to `just test`. The release runs it after its own
# `just test` on the same commit, so nothing here repeats a gate `test`
# already ran: bench compilation (`--no-run`), ergo-sbe and cluster rustdoc
# and check-publish-set (in `policy`) are in `test`.
_release-check-extras: check-coverage check-generated-rustdoc check-strict-docs
    ./scripts/check-book-fences.sh
    ./scripts/check-book-content.sh
    ./scripts/check-book-anim.py
    # A diagram whose sources changed since it was verified blocks the
    # release: re-verify it, update it, then restamp (verification.md).
    ./scripts/check-book-diagrams.sh
    # One invocation: neither dependency is on crates.io at the new version yet.
    cargo publish -p ergo-sbe -p ergo-sbe-inspect -p ergo-aeron-tools --dry-run --allow-dirty
    RUSTDOCFLAGS='-D warnings' cargo doc -p ergon-tune --all-features --no-deps
    cargo publish -p ergon-tune --dry-run --allow-dirty
    bash scripts/check-packaged-cluster-features.sh --list
    bash scripts/check-packaged-cluster-features.sh --unpack --package ergo-sbe
    # ergo-aeron-cluster unpack-and-build waits until ergo-sbe is on crates.io (publish step below).
    @echo "=== bench-cold (generated-size + compile-time diagnostic) ==="
    bash scripts/measure-codegen-cold-path.sh

# FIX SBE conformance: byte-identity of ergon's responses, then the Java
# RLValidator over them, against the suite commit in scripts/fix-sbe-conformance-pin.txt.
# Needs Java 17+ and Maven; fetches the suite on first use.
test-fix-sbe-conformance:
    bash scripts/run-fix-sbe-conformance.sh

# Release when the benchmark gates were already proven on a QUIET machine.
#
# Why this exists: `just release` runs the benchmark gates ~40 minutes into its
# own run, so they execute on a machine hot from compiling and testing. On the
# tightest maintained pair (encode_scalar_body_only, against a hard 1.00
# ceiling) noise from that load can decide pass/fail on identical code.
#
# This recipe does NOT weaken anything. Every gate still runs except the bench
# re-run, and step 9/9 (`package-bench-artifacts.sh`) fails closed unless BOTH
# profile run-manifests stamp the current HEAD. So publishing without fresh,
# commit-matched benchmark evidence remains impossible — the evidence just has
# to be produced on an idle machine first:
#
#   just bench-cluster && just bench && just bench-historic   # quiet machine
#   just release-verified                                     # same commit
#
# Re-run the benches if you commit anything afterwards; the manifest check will
# reject stale evidence rather than let it through.
# Release with benchmark gates already proven on a quiet machine
release-verified: _check-release-notes
    @echo "=== 0/8 confirm benchmark evidence exists for HEAD ==="
    bash scripts/package-bench-artifacts.sh /tmp/ergon-bench-evidence-precheck
    @rm -rf /tmp/ergon-bench-evidence-precheck
    just _release-pre
    just _release-post

# Full release gate: test + bench → publish → tag → GitHub release → bump.
# The LLM must bump the version + write changelog + write release notes before
# calling this. The version is read from workspace Cargo.toml.
#
# Starts from pristine sources (`_reset-sources`: submodules reset to their
# pins, generated sample codecs removed) but keeps the cargo target
# directories: cargo fingerprints source, flags and toolchain, build scripts
# declare rerun-if-changed (check-rerun-if-changed.sh), and the publish dry
# runs and the packaged --unpack check build from the packaged sources. Run
# `just clean` first for a cold build.
#
# Runs the benchmark gates inline, ~40 min in, on a machine hot from the test
# suite. If the tightest maintained ratio fails there, re-measure on an idle
# machine before believing it, then use `just release-verified`.
# Full release: test, bench, publish, tag, GitHub release, version bump
release: _check-release-notes
    just _reset-sources
    just _release-pre
    @echo "=== 5/8 benchmark gates (cluster + parity + historic) ==="
    just bench-cluster
    just bench
    just bench-historic
    just _release-post

# Gates 1-4. Shared by `release` and `release-verified`.
_release-pre:
    # First, so a release started on a feature branch stops before hours of gates.
    bash {{justfile_directory()}}/scripts/check-release-on-main.sh
    @echo "=== 1/8 supply-chain audit ==="
    # No `-` prefix: these must BLOCK the release. They previously ignored their
    # exit codes, so a live RUSTSEC advisory printed "error: 1 vulnerability
    # found!" and the release published straight past it. Record unreachable
    # advisories as documented ignores (deny.toml AND .cargo/audit.toml — the
    # two tools read different files) rather than re-muting the gate.
    cargo deny check
    cargo audit
    @echo "=== 2/8 test suite (clippy + tests + samples + cluster) ==="
    just test
    @echo "=== 3/8 miri UB detection ==="
    cargo +nightly miri test --manifest-path sbe/miri-fixtures/Cargo.toml
    @echo "=== 4/8 fuzz corpus replay ==="
    bash scripts/run-fuzz-replay.sh

# Gates 6-9 plus publish/tag/release. Shared by both release paths.
_release-post:
    # Mutation testing is deliberately NOT on the release path. `cargo mutants
    # --jobs 1` takes ~16 h and builds a full tree per mutant, which on a 16 GB
    # machine exhausted the disk and killed the 0.1.17 release mid-run. It stays
    # a real, runnable gate — `just check-mutation` — but it is manual, and the
    # cheap config check is what the release enforces.
    @echo "=== 6/8 mutation configuration (config only; full run is manual) ==="
    ./scripts/check-mutation-config.sh
    @echo "=== 7/8 reference reproducibility ==="
    # The sbe-tool reference check already ran in step 2 (`just test`) on this commit.
    just check-bench-reference
    @echo "=== 8/9 release check (what step 2 did not already run) ==="
    just _release-check-extras
    # Not in `_release-check-extras`, which the hosted release workflow runs on
    # Java 25 and 4 CPUs: the conformance suite is only exercised on Java 17
    # (also weekly in nightly.yml), and the kind lane needs Docker with 6 CPUs.
    @echo "=== 8b/9 FIX SBE conformance: pinned suite, Java RLValidator ==="
    just test-fix-sbe-conformance
    @echo "=== 8c/9 published chart and image on kind ==="
    just test-nri-published
    @echo "=== 9/9 package benchmark evidence (fail-closed) ==="
    mkdir -p release-assets
    bash scripts/package-bench-artifacts.sh release-assets
    @echo "=== publish ergo-sbe ==="
    cargo publish -p ergo-sbe
    @echo "=== packaged cluster features (fail-closed) ==="
    bash scripts/check-packaged-cluster-features.sh --unpack
    @echo "=== publish ergo-aeron-cluster ==="
    cargo publish -p ergo-aeron-cluster
    @echo "=== publish ergon-tune ==="
    cargo publish -p ergon-tune
    # ergo-aeron-tools depends on ergo-sbe-inspect.
    @echo "=== publish ergo-sbe-inspect, ergo-aeron-tools ==="
    cargo publish -p ergo-sbe-inspect
    cargo publish -p ergo-aeron-tools
    @echo "=== tag ==="
    just _tag
    @echo "=== GitHub release (with bench archives) ==="
    gh release create --repo mimran1980/ergon v$(cargo metadata --format-version 1 --no-deps 2>/dev/null | jq -r '.packages[] | select(.name == "ergo-sbe") | .version') --title "ergon v$(cargo metadata --format-version 1 --no-deps 2>/dev/null | jq -r '.packages[] | select(.name == "ergo-sbe") | .version')" --notes-file /tmp/ergon-release-notes.md release-assets/*.tar.gz
    @echo "=== release v$(cargo metadata --format-version 1 --no-deps 2>/dev/null | jq -r '.packages[] | select(.name == "ergo-sbe") | .version') complete ==="

# Never tags a commit that is not on main (v0.1.45 was tagged on a branch commit).
_tag:
    bash {{justfile_directory()}}/scripts/check-release-on-main.sh
    git tag v$(cargo metadata --format-version 1 --no-deps 2>/dev/null | jq -r '.packages[] | select(.name == "ergo-sbe") | .version')
    git push origin v$(cargo metadata --format-version 1 --no-deps 2>/dev/null | jq -r '.packages[] | select(.name == "ergo-sbe") | .version')

# After the Binaries workflow has attached a release's archives: download them
# and write the Homebrew formulae to tmp/homebrew-tap/. Publishes nothing.
homebrew-formulae version:
    dir=$(mktemp -d) && gh release download v{{version}} --repo mimran1980/ergon --pattern 'ergo-aeron-tools-*' --pattern 'sbe-inspect-*' --dir "$dir" && bash scripts/fill-homebrew-formulae.sh "$dir" {{version}} tmp/homebrew-tap/Formula

_check-release-notes:
    @test -f /tmp/ergon-release-notes.md || (echo "ERROR: write release notes to /tmp/ergon-release-notes.md first" >&2 && exit 1)

# Run cargo-deny and cargo-audit supply-chain checks.
audit:
    cargo deny check
    cargo audit

# ── test ──────────────────────────────────────────────────────────────────

_test-prepare:
    @echo "=== 1/7 fmt ==="
    cargo fmt --all --check
    @echo "=== 2/7 clippy (workspace + samples) ==="
    cargo clippy --workspace --all-targets --all-features --exclude ergo-aeron-cluster-test-harness --exclude ergo-aeron-tools -- -D warnings
    cargo clippy -p ergo-aeron-cluster --all-targets -- -D warnings
    @echo "=== 3/7 references ==="
    ./scripts/regenerate-golden.sh --check
    ./scripts/regenerate-sbe-tool-reference.sh --check
    ./scripts/regenerate-sbe-inspect-json-reference.sh --check
    ./scripts/regenerate-codegen-matrix-fixture.py --check

# Two build streams after Gradle. Samples have their own targets and bench
# uses target/release. Join before the live driver checks and Java harness.
[parallel]
_test-rust: _test-workspace _test-samples-and-benches

_test-samples-and-benches:
    @echo "=== 4/7 standalone samples ==="
    cd samples/l3-book && cargo test -- --test-threads=1
    cd samples/sbe-feature-tour && cargo test -- --test-threads=1
    cd samples/sbe-codegen-examples && cargo run --example flyweight >/dev/null && cargo run --example domain_objects >/dev/null
    cd samples/exchange-example && cargo test -- --test-threads=1
    cd samples/cluster-rfq && cargo build --examples
    @echo "=== 4/7 benchmark compilation ==="
    cargo bench -p ergo-sbe-benchmarks --no-run
    cargo bench -p ergo-aeron-cluster --no-run
    cd samples/l3-book && cargo bench --no-run

_test-workspace:
    @echo "=== 4/7 unit + integration tests ==="
    cargo check --manifest-path sbe/fuzz/Cargo.toml --bins
    cargo test --manifest-path sbe/miri-fixtures/Cargo.toml
    # ergo-sbe and its benchmarks crate run tests in parallel (scratch crates
    # compile outside cargo's lock: sbe/tests/common/scratch.rs); the rest keep one thread.
    cargo test -p ergo-sbe -p ergo-sbe-benchmarks --all-features
    # Without default features every ergo-sbe test target must still build, and
    # the unit tests and domain_objects_test, whose cases differ by feature, run.
    cargo test -p ergo-sbe --no-default-features --no-run
    cargo test -p ergo-sbe --no-default-features --lib --test domain_objects_test
    cargo test --workspace --all-features --exclude ergo-sbe --exclude ergo-sbe-benchmarks --exclude ergo-aeron-cluster --exclude ergo-aeron-cluster-test-harness --exclude ergo-aeron-tools -- --test-threads=1
    cargo test -p ergo-aeron-cluster -- --test-threads=1

# Everything: unit, integration, doctests, Java cluster, samples, bench compile
test: policy _test-prepare _test-rust
    @echo "=== 5/7 tools, product rustdoc and live samples ==="
    # ergo-aeron-tools in its three forms (clippy + tests each): default, without
    # the archive control reader, then the library with no feature
    just check-aeron-tools
    just check-aeron-tools-no-archive
    just check-aeron-tools-core
    # ergo-sbe's doctests and docs_validation_test already ran in 4/7 via
    # `cargo test -p ergo-sbe --all-features`
    RUSTDOCFLAGS='-D warnings' cargo doc -p ergo-sbe --all-features --no-deps
    # cluster doctests already ran in 4/7 via `cargo test -p ergo-aeron-cluster`
    RUSTDOCFLAGS='-D warnings' cargo doc -p ergo-aeron-cluster --no-deps
    just run-sample </dev/null
    just run-sample write </dev/null
    @echo "=== 6/7 Aeron Cluster Java lifecycle + HA sample, ergo-aeron-tools archive tabs ==="
    just fetch-aeron-jars
    cargo test -p ergo-aeron-cluster-test-harness -- --test-threads=1
    just test-aeron-tools-archive
    just run-sample archive </dev/null
    cd samples/cluster-ha-orderbook && cargo test --features test-harness -- --test-threads=1
    cd samples/cluster-tutorial && cargo fmt --check
    cd samples/cluster-tutorial && cargo clippy --all-targets -- -D warnings
    cd samples/cluster-tutorial && cargo run --quiet
    cd samples/cluster-tutorial && cargo test
    cd samples/cluster-rfq && cargo clippy --all-targets --features test-harness -- -D warnings
    cd samples/cluster-rfq && cargo run --quiet --features test-harness --example rfq_client
    cd samples/cluster-rfq && cargo run --quiet --features test-harness --example auction_client
    @echo "=== 7/7 instruction ceilings ==="
    just _test-instructions
    @echo ""
    @echo "=== test: complete ==="

# Workspace unit tests only.
test-unit: policy
    # ergo-sbe and its benchmarks crate run tests in parallel (scratch crates
    # compile outside cargo's lock: sbe/tests/common/scratch.rs); the rest keep one thread.
    cargo test -p ergo-sbe -p ergo-sbe-benchmarks --all-features
    cargo test --workspace --all-features --exclude ergo-sbe --exclude ergo-sbe-benchmarks --exclude ergo-aeron-cluster --exclude ergo-aeron-cluster-test-harness --exclude ergo-aeron-tools -- --test-threads=1
    cargo test -p ergo-aeron-cluster -- --test-threads=1
    cargo test -p ergo-aeron-tools -- --test-threads=1
    cargo test -p ergo-aeron-tools --no-default-features --features cli,tui -- --test-threads=1

# Every test gate: standard suite + Miri UB detection + fuzz corpus replay.
# A green `just test-all` means every test ran and every test passed.
test-all: policy test
    @echo "=== 8/9 miri (UB detection) ==="
    cargo +nightly miri test --manifest-path sbe/miri-fixtures/Cargo.toml
    @echo "=== 9/9 fuzz corpus replay ==="
    bash scripts/run-fuzz-replay.sh
    @echo ""
    @echo "=== test-all: complete ==="

# Rebuild every pinned official sbe-tool reference in a temporary directory.
check-sbe-references:
    ./scripts/regenerate-sbe-tool-reference.sh --check
    bash scripts/tests/test-sbe-inspect-json-reference.sh
    ./scripts/regenerate-sbe-inspect-json-reference.sh --check

# Regenerate the checked-in generated-code golden through a non-test command.
update-golden:
    ./scripts/regenerate-golden.sh

# Rebuild the generated-code golden in a temporary file and compare bytes.
check-golden:
    ./scripts/regenerate-golden.sh --check

# Regenerate book/src/project/performance.md from the benchmark artifacts.
perf-page:
    python3 -I scripts/generate-performance-page.py

# Compile all libFuzzer targets and run the deterministic corpus replay.
check-fuzz:
    cargo check --manifest-path sbe/fuzz/Cargo.toml --bins
    cargo test -p ergo-sbe --test hostile_input_replay_test -- --test-threads=1

# Run and compare line/function/region coverage with the checked-in ratchet.
check-coverage:
    ./scripts/check-coverage-ratchet.sh

# Mutate parser/resolver/codegen critical paths and reject missed or timed-out
# mutants. This is a MANUAL gate — too slow for CI (~16 h with --jobs 1).
# Run locally before landing codegen changes; use --jobs 1 to avoid
# exhausting disk space with parallel build trees.
# Mutation testing of parser, resolver and codegen (manual; about 16 h)
check-mutation:
    ./scripts/check-mutation-config.sh
    cargo mutants --jobs 1
    ./scripts/check-mutation-ratchet.sh

# ── formatting ─────────────────────────────────────────────────────────────

# Format all handwritten source.
fmt:
    cargo fmt --all
    cd samples/exchange-example && cargo fmt
    cd samples/cluster-ha-orderbook && cargo fmt
    cd samples/cluster-rfq && cargo fmt
    cd samples/cluster-tutorial && cargo fmt

# Auto-fix: fmt + clippy --fix (same feature split as check).
fix:
    just fmt
    cargo clippy --workspace --all-targets --all-features --exclude ergo-aeron-cluster-test-harness --fix --allow-dirty --allow-staged -- -D warnings
    cargo clippy -p ergo-aeron-cluster --all-targets --fix --allow-dirty --allow-staged -- -D warnings
    cd samples/exchange-example && cargo clippy --all-targets --all-features --fix --allow-dirty --allow-staged -- -D warnings
    cd samples/cluster-ha-orderbook && cargo clippy --all-targets --fix --allow-dirty --allow-staged -- -D warnings
    cd samples/cluster-rfq && cargo clippy --all-targets --fix --allow-dirty --allow-staged -- -D warnings

# ── benchmarks ─────────────────────────────────────────────────────────────

# Benchmark parity — ergo-sbe vs sbe-tool head-to-head.
# Gate: every maintained ergon/sbe-tool ratio must stay at or below its ceiling
# (1.00 except the listed exceptions; no tolerance added) in BOTH profiles, or
# be inconclusive: over the ceiling but inside the measured A/A noise band
# (reported, not failed; scripts/check-bench-gate.sh). Both are blocking: a regression
# that only appears without LTO is still a regression for downstream consumers.
# Each invocation owns a unique result root, so the gate can only read estimates
# produced by that same invocation.
# Uses trusted direct wraps for fair comparison (sbe-tool's wrap does not validate).
# Head-to-head ergon vs sbe-tool benches; every ratio gated against its ceiling in both LTO profiles
bench:
    ./scripts/run-sbe-bench.sh

# Base-vs-branch A/B with an A/A control (base rebuilt with a layout salt):
# three arms in rotated order under the Mac bench lock, judged per scenario
# against the larger of the round spread and the A/A cross-build shift.
# Exit 0 PASS, 1 FAIL, 2 missing evidence, bad arguments or a failed run,
# 3 UNSTABLE rows, 4 no salt size moves the timed code.
# Usage: just bench-ab <base> <branch> [--suite sbe|cluster] [--rounds 3|6|...] [--salt-only]
# Base vs branch, judged against an A/A rebuild of base; see sbe/BENCHMARKS.md
bench-ab base branch *args:
    ./scripts/bench-ab.sh {{base}} {{branch}} {{args}}

# Group-codegen comparison under both optimization profiles. sbe-tool is
# intentionally measured in both: the audit found it stable without LTO while
# pre-fix ergon regressed because generated entry setters did not inline.
# Group-codegen comparison against sbe-tool, both LTO profiles
bench-groups:
    cargo bench -p ergo-sbe-benchmarks --bench group_encode_bench
    cargo bench -p ergo-sbe-benchmarks --bench group_encode_decimal_bench
    CARGO_TARGET_DIR=target/bench-no-lto CARGO_PROFILE_BENCH_LTO=false CARGO_PROFILE_BENCH_CODEGEN_UNITS=1 cargo bench -p ergo-sbe-benchmarks --bench group_encode_bench

# Historic ergo-only benchmarks — null-as-option, converters, bulk_add.
# Gate: compares against stored baselines to detect silent regressions.
# `--noplot`: the gate reads only Criterion's JSON estimates.
# The gate reads the directory the bench writes to (CARGO_TARGET_DIR moves it),
# and the historic estimates are removed first: `just release` keeps target
# directories, so an estimate left by an earlier run of a since-renamed bench
# must not stand in for one this run did not produce.
bench-historic:
    #!/usr/bin/env bash
    set -euo pipefail
    crit="${CARGO_TARGET_DIR:-$PWD/target}/criterion"
    rm -rf "$crit"/ergo_historic_*
    CRITERION_HOME="$crit" cargo bench -p ergo-sbe-benchmarks --bench ergo_historic_bench -- --noplot
    ./scripts/check-bench-historic.sh "$crit"

# Regenerate historic baselines after verifying no regressions.
bench-historic-update:
    cargo bench -p ergo-sbe-benchmarks --bench ergo_historic_bench
    scripts/update-historic-baseline.sh

# Expanded non-gating codec matrix and offset/alignment diagnostics.
# `versioned_l3_bench` is ergon-vs-ergon (base lane vs `.memoized()`, access
# order) — it has no sbe-tool arm, so it informs the lane guidance in the book
# rather than gating a ratio. Both LTO profiles, because the cache changes
# decoder size and inlining.
# Non-gating codec matrix and offset/alignment diagnostics, both LTO profiles
bench-diagnostics:
    cargo bench -p ergo-sbe-benchmarks --bench codec_matrix_bench
    cargo bench -p ergo-sbe-benchmarks --bench alignment_bench
    cargo bench -p ergo-sbe-benchmarks --bench cold_path_bench
    cargo bench -p ergo-sbe-benchmarks --bench latency_distribution
    cargo bench -p ergo-sbe-benchmarks --bench versioned_l3_bench
    CARGO_TARGET_DIR=target/bench-no-lto CARGO_PROFILE_BENCH_LTO=false CARGO_PROFILE_BENCH_CODEGEN_UNITS=1 cargo bench -p ergo-sbe-benchmarks --bench versioned_l3_bench

# Fresh generated-crate compile/source/binary-size report.
bench-cold:
    ./scripts/measure-codegen-cold-path.sh

# Mechanism-level evidence: raw Callgrind instruction/branch counts plus
# disassembly for the named perf-probe symbols, in both optimisation profiles.
# Requires a Linux host with Valgrind and llvm-objdump; it fails closed rather
# than degrading to a timing harness, and fails if ergon Ir/op exceeds sbe-tool
# outside the exceptions documented in scripts/compare-sbe-probe-pairs.py.
# Callgrind instruction counts and disassembly per probe; fails if ergon Ir/op exceeds sbe-tool beyond its documented exception
bench-instructions:
    ./scripts/run-sbe-instruction-probes.sh --all-profiles

# Every generated SBE hot method against its recorded maximum in
# sbe/benchmarks/instruction-ceilings.tsv, both LTO profiles; any rise fails.
# Raising a ceiling needs the repository owner's yes.
# Instructions per generated hot method; fails on any rise (Linux + Valgrind)
check-instructions:
    python3 -I scripts/check-instruction-ceilings.py

[linux]
_test-instructions: check-instructions

[macos]
_test-instructions:
    @echo "instruction ceilings: Callgrind needs Linux; CI and a Linux 'just test' run them"

# Same mechanism-level evidence as `bench-instructions`, for cluster codec
# pairs — currently `cluster_decode_session_event`, the pair carrying a
# documented no-LTO-only wall-clock allowance (see check-bench-gate.sh).
# Same Linux/Valgrind/llvm-objdump requirement and fail-closed contract.
# Callgrind instruction counts for the cluster codec pairs (Linux + Valgrind)
bench-cluster-instructions:
    ./scripts/run-cluster-instruction-probes.sh --all-profiles

# Regenerate the two sbe-tool comparators the head-to-head benches measure
# against, from the pinned simple-binary-encoding submodule.
# Regenerate the sbe-tool comparators from the pinned submodule
update-bench-reference:
    ./scripts/regenerate-sbe-benchmark-reference.sh

# Verify those comparators are reproducible without touching tracked files.
check-bench-reference:
    ./scripts/regenerate-sbe-benchmark-reference.sh --check

# Cluster codec benchmarks (ergo-sbe vs sbe-tool head-to-head).
# Criterion results must be separated by profile: CARGO_TARGET_DIR only moves
# the binary tree. Relative CARGO_TARGET_DIR / CRITERION_HOME can resolve under
# the package dir (cluster/) rather than the workspace root, so both must be
# absolute workspace paths. package-bench-artifacts expects:
#   LTO    → <repo>/target/criterion
#   no-LTO → <repo>/target/bench-no-lto/criterion
#
# `--noplot`: the gate and the release archives read only Criterion's JSON
# estimates, so the HTML/SVG reports (about 10% of each run) are not drawn.
# Sampling is unchanged.
#
# Each profile is measured BENCH_REPEATS times (default 5), and every
# invocation is snapshotted under `repeats/<k>/`. One invocation's confidence
# interval is not the harness's resolution: identical code walked 3.5 % across
# three invocations on 2026-10-20 while each run's own ratio CI was ±0.5 %.
# The gate grades the envelope of the invocations, and a pair it cannot
# separate establishes no winner rather than a breach.
#
# Every invocation is taken twice, arms in registration order and then reversed
# (`ERGON_BENCH_ARM_ORDER`), the second into `repeats-reversed/<k>/`: the arm
# that runs first in a Criterion group is measured differently from the one
# after it. The gate combines the two orders per invocation, so neither arm
# gains from going first, and refuses a run that lacks either order. This
# doubles the invocations: BENCH_REPEATS=5 is 20 `cargo bench` runs.
# Cluster codec benches, ergon vs sbe-tool, both LTO profiles
bench-cluster:
    #!/usr/bin/env bash
    set -euo pipefail
    root="{{justfile_directory()}}"
    lto_crit="$root/target/criterion"
    no_lto_crit="$root/target/bench-no-lto/criterion"
    no_lto_target="$root/target/bench-no-lto"
    repeats="${BENCH_REPEATS:-5}"
    mkdir -p "$lto_crit" "$no_lto_crit"
    commit="$(git -C "$root" rev-parse HEAD)"
    rustc_v="$(rustc --version)"
    target="$(rustc -vV | sed -n 's/^host: //p')"
    run_id="cluster-$(date -u +%Y%m%dT%H%M%SZ)-$(git -C "$root" rev-parse --short HEAD)"
    stamp="$root/scripts/stamp-cluster-bench-manifest.sh"
    snap="$root/scripts/snapshot-bench-repeat.sh"
    # measure <label> <criterion dir> [NAME=value ...]: `repeats` invocations,
    # each in both arm orders, snapshotted per invocation.
    measure() {
        local label="$1" crit="$2" k order tree
        shift 2
        up_start="$(uptime)"
        echo "=== uptime at the start of cluster $label ===" && echo "$up_start"
        # A stale snapshot from an earlier run would widen this run's envelope
        # with foreign evidence; the gate refuses a mixed one, so clear it here.
        rm -rf "$crit/repeats" "$crit/repeats-reversed"
        for k in $(seq 1 "$repeats"); do
            for order in forward reversed; do
                tree=repeats
                [ "$order" = reversed ] && tree=repeats-reversed
                echo "=== cluster $label — invocation $k/$repeats, $order arm order ==="
                # The Criterion home is shared with other bench binaries, and
                # Criterion leaves `new/` in place for groups this binary does
                # not touch. The marker bounds the snapshot to what this
                # invocation is about to write.
                touch "$crit/.bench-since"
                env "$@" CRITERION_HOME="$crit" ERGON_BENCH_ARM_ORDER="$order" \
                    cargo bench -p ergo-aeron-cluster --bench cluster_codec_bench -- --noplot
                "$snap" "$crit" "$k" "$tree"
            done
        done
        up_end="$(uptime)"
        echo "=== uptime at the end of cluster $label ===" && echo "$up_end"
    }
    # LTO-on (release profile: lto=true, codegen-units=1)
    measure LTO "$lto_crit"
    BENCH_UPTIME_START="$up_start" BENCH_UPTIME_END="$up_end" "$stamp" "$lto_crit" lto "$run_id" "$commit" "$rustc_v" "$target"
    # LTO-off — publish both profiles per the benchmark fairness matrix
    measure no-LTO "$no_lto_crit" \
        CARGO_TARGET_DIR="$no_lto_target" \
        CARGO_PROFILE_BENCH_LTO=false \
        CARGO_PROFILE_BENCH_CODEGEN_UNITS=1
    BENCH_UPTIME_START="$up_start" BENCH_UPTIME_END="$up_end" "$stamp" "$no_lto_crit" no-lto "$run_id" "$commit" "$rustc_v" "$target"
    echo ""
    echo "=== uptime at the end of the run ===" && uptime
    # Each gate's stdout is kept as gate.txt beside its estimates; the report
    # reads it to list PASS, INCONCLUSIVE and FAIL apart.
    gate_rc=0
    echo "=== Gate (LTO) ==="
    ./scripts/check-bench-gate.sh "$lto_crit" 0 cluster --run-id "$run_id" > "$lto_crit/gate.txt" || gate_rc=1
    cat "$lto_crit/gate.txt"
    echo "=== Gate (no-LTO) ==="
    ./scripts/check-bench-gate.sh "$no_lto_crit" 0 cluster --run-id "$run_id" > "$no_lto_crit/gate.txt" || gate_rc=1
    cat "$no_lto_crit/gate.txt"
    echo "=== Per arm: n, mean, batch-mean min, p50, p99, p99.99, max; gate verdicts (LTO) ==="
    python3 -I ./scripts/bench-cluster-report.py "$lto_crit" LTO --gate "$lto_crit/gate.txt"
    echo "=== Per arm: n, mean, batch-mean min, p50, p99, p99.99, max; gate verdicts (no-LTO) ==="
    python3 -I ./scripts/bench-cluster-report.py "$no_lto_crit" no-LTO --gate "$no_lto_crit/gate.txt"
    exit "$gate_rc"
