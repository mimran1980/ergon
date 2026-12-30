# Verification and release

```sh
cargo test -p ergo-sbe --all-features
cargo test -p ergo-sbe --doc --all-features
RUSTDOCFLAGS="-D warnings" cargo doc -p ergo-sbe --all-features --no-deps
cargo clippy -p ergo-sbe --all-targets --all-features -- -D warnings
```

`ergo-sbe-inspect` has its own lane (`test-lanes.tsv`): `cargo test -p
ergo-sbe-inspect --all-features` runs its oracle-parity tests (every field the
generated `Display` prints must appear in the runtime output), corpus,
property and robustness tests, the `sbe-inspect` filter's tests (input it
does not recognise comes out byte for byte, streams cut at every byte give the
same output), the schema-URL tests against a local server the test starts,
and the tests that write the output shown in the
[inspect chapters](../inspect/overview.md). Its fuzz targets `inspect_bytes` and
`inspect_filter` are built with the other fuzz targets and are not among the six
replayed at release.

Choose the default build for normal use, `cli,tui` alone for the command line
and terminal without archive control, or the core for library users. **Recipe**
runs that build directly. **Also run by** names the larger check. `-D warnings`
treats warnings as errors.

| Build | Recipe | Also run by | What it runs |
|---|---|---|---|
| Default, including the archive control reader | `just check-aeron-tools` | `just check-local` | clippy with `-D warnings` and `cargo test -p ergo-aeron-tools -- --test-threads=1` |
| Without the archive control reader (`--no-default-features --features cli,tui`) | `just check-aeron-tools-no-archive` | `just test` | the same |
| The library with no feature at all | `just check-aeron-tools-core` | `just test` | clippy and the library's own tests with `--lib --no-default-features` |

The workspace-wide `--all-features` runs exclude the crate, because they never
build it without the archive control reader. None of the builds needs a JDK, or
the Aeron jars of `just fetch-aeron-jars`. The lane runs:

- core tests: every tab's view state driven by actions alone, with no terminal;
- the key-table and terminal drawing tests;
- property tests over hostile values in a read (any counter value, time or text);
- crafted-file tests: copies of a live driver's files with a label length, an
  error log entry or a loss report entry made to lie, and a heartbeat that
  cannot be read. The binary must refuse or note them, not crash;
- reader and command-line tests against an embedded C media driver the tests
  start;
- passive tap tests: messages read whole and in order, reassembled, skipped and
  counted once the driver has cleaned them (never torn), on a publication and on
  an image of a second driver, and a lying log file refused. T14 publishes four
  term windows with a paused tap attached and asserts no back pressure and no new
  counter, beside a control that attaches a subscription that stops polling and
  must see back pressure. `messages --follow` into a pipe nobody reads is held to
  the same test;
- log inspector tests on a live driver's log, which pins the metadata offsets,
  and on hand-built logs with lying frame lengths, metadata and tail counters;
- `driver terminate` only against drivers the tests start in their own
  directories: one whose termination validator allows the request (it must stop)
  and one that denies it (it must still run, exit 1). T15 walks the action table,
  giving each action every refused combination of `--write` and `--confirm`, and
  checks that the allowing driver never heard a request.

Aeron's C readers trust the lengths in a file, so `read` checks the counter label
lengths, the error log entries and the loss report entries itself before calling
them. The other `cnc.dat` fields are checked only by Aeron (its file-size and
version checks), and a file rewritten by something other than the driver between
the check and the read is not covered. `just policy` checks that the crate with
no features has no terminal or command-line crate in its dependency tree.

The archive tabs' offline reader is tested on a fixture archive a real Java
archive made (`tests/archive/fixture/`). Its reading must equal what
`ArchiveTool` printed for it (descriptors, states, counts, the mark file, every
frame). Every `archive-dir` command must succeed on a read-only copy and change
no byte or modification time. Catalogue, mark file, segment and frame lengths
that lie, FIFOs and symbolic links must be refused or noted.

The crate's `java-tests` lane (`just test-aeron-tools-archive`, part of
`just test`, after `just fetch-aeron-jars`) starts its own Java archive per test.
It checks that `ArchiveTool` still prints the stored outputs for the fixture
(`ERGO_AERON_BLESS=1` remakes both), that the online reader lists what the
catalogue holds and, with a subscription on the archive's control stream, that
the tool sent read requests only and the archive's files did not change.

## Release path

Before tagging, run `./scripts/check-book-diagrams.sh`. It names each
diagram and animation in `book/diagrams.tsv` whose verified sources changed
since its stamp. For each one, re-check every label and number against the code,
update it, then run
`./scripts/check-book-diagrams.sh --restamp <diagram>`. Step 8/9 runs the same
check and fails on any diagram left stale.

`just release` runs benchmarks. `just release-verified` first checks for saved
benchmark evidence at HEAD (the current commit) and reuses it. Both run the
shared checks. They require local `main` at most one commit ahead of
`origin/main`. `just _tag` checks again before tagging.

The step labels match the `justfile` output, including its mix of `/8` and `/9`.
A failed check blocks release. Fuzz replay feeds saved inputs back to the code.
A dry run checks a package without publishing it.

| Step | What runs once |
|---|---|
| start | `just release` only: `_reset-sources` resets the `simple-binary-encoding` submodule to its pinned commit and removes the gitignored sample codecs so cargo regenerates them (`just release-verified` instead starts at 0/8, checking the benchmark evidence for HEAD). Cargo target directories are kept (cargo fingerprints source, flags and toolchain); run `just clean` first for a cold build |
| 1/8 | `cargo deny check` and `cargo audit` check dependencies |
| 2/8 | `just test`, including the sbe-tool reference check, rustdoc and bench compilation |
| 3/8 | Miri checks the SBE fixtures for undefined behaviour |
| 4/8 | fuzz replay: one `cargo fuzz build`, then all six targets at once, 30 s each (`scripts/run-fuzz-replay.sh`) |
| 5/8 | `just release` only. Run Cluster, parity and historic benchmarks. `--noplot` omits plots. The gates read JSON estimates and check run ids for parity and Cluster. The historic run clears earlier estimates first. |
| 6/8 | Check mutation test configuration. The full mutation run is manual. |
| 7/8 | `just check-bench-reference` checks that the reference codecs can be regenerated. |
| 8/9 | `_release-check-extras`: coverage, book checks, publish dry runs, packaged checks. `just release-check` is `just test` plus this |
| 8b/9 | `just test-fix-sbe-conformance`: the FIX SBE conformance suite at its pinned commit and the Java RLValidator over ergo-sbe's responses (also weekly in `nightly.yml`). Not in `release-check`, which the hosted release workflow runs on Java 25 |
| 8c/9 | `just test-nri-published`: installs the published `ergon-shared-cpus` chart and image into a throwaway kind cluster ([Latency pods](../deploy/latency-pods.md)). Needs Docker with 6 CPUs, which a hosted runner lacks. Last run on kind: chart `0.1.8`, in the 0.1.48 release |
| 9/9 | Package the benchmark evidence in `release-assets` before publishing. |

`check-publish-set.sh` fails if `_release-pre` stops running `just test`, if
a release recipe skips `_release-pre`, or if either path stops reaching the
dry runs.

What the workspace publishes, what it takes from crates.io, and the order of
the steps:

{{#include ../diagrams/ergon-release.html}}

The publish order is `ergo-sbe`, `ergo-aeron-cluster`, `ergon-tune`,
`ergo-sbe-inspect`, `ergo-aeron-tools`. `ergo-sbe`, `ergo-sbe-inspect` and
`ergo-aeron-tools` are dry-run in one `cargo publish`, because neither
dependency is on crates.io at the new version yet. The `ergo-aeron-tools`
verify build links ergo-aeron's prebuilt Aeron libraries, so on a supported
target it needs no CMake, C compiler or JDK.

`just policy` and the cheap gates in `just preflight` run at the same time
(`scripts/run-parallel.sh`); every script runs to the end and any failure
fails the recipe. The coverage ratchet runs ergo-sbe tests at default threads.

Performance method:
[Benchmarks](../sbe/benchmarks.md)
(not in the crates.io package).

## SBE parity gate artifacts (1.0 streak)

`release.yml` runs `just bench` and `just bench-cluster`, then attaches the
Criterion archives (`*.tar.gz`) and `sbe-bench-gate-no-lto.txt` to the GitHub
release. That output is the record for
[Road to 1.0](road-to-1.0.md) criterion 2. Run the same locally after a
material codegen change:

```sh
just bench   # stamps target/bench-runs/<run-id>/ and runs the gate
```

Do not raise ceilings to pass.
