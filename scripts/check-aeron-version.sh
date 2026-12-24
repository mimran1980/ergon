#!/usr/bin/env bash
# Every Aeron this repo builds or tests against must be the same release:
#   - the Aeron that ergo-aeron's crates in Cargo.lock bundle (ergo-aeron-src's
#     aeron/version.txt, found through `cargo metadata`, so a [patch] or path
#     source counts), and in every other Cargo.lock in the tree, such as the
#     samples' (gitignored, resolved by `just build`),
#   - .upstream-pins: its aeron= release, with a sha256 for each of that
#     release's jars the tests load, and every jar cached under
#     target/aeron-jars/ must match its pinned sha256.
# No jar need be cached. No network (cargo runs --offline --locked) and no Java.
# Fixture mode: set AERON_VERSION_ROOT to another git checkout.
set -euo pipefail

root=${AERON_VERSION_ROOT:-$(cd "$(dirname "$0")/.." && pwd)}

python3 - "$root" <<'PY'
import hashlib, json, os, pathlib, re, subprocess, sys, tomllib

root = pathlib.Path(sys.argv[1]).resolve()
NAME = "check-aeron-version"
# The ergo-aeron crate that packages Aeron's sources. Its others count only if
# they carry aeron/version.txt.
BUNDLING = {"ergo-aeron-src"}
PIN = ".upstream-pins"
# The files of the aeron= release that the tests load.
REQUIRED = (
    "aeron-all-{}.jar",
    "aeron-all-{}-sources.jar",
    "aeron-cluster-{}.jar",
    "aeron-archive-{}.jar",
    "aeron-samples-{}.jar",
)

versions = []  # (version, source)
problems = []


def is_ergo_aeron(name):
    # Not ergon's own ergo-aeron-tools and ergo-aeron-cluster*.
    return name in ("ergo-aeron", "ergo-aeron-src") or name.startswith("ergo-aeron-sys")


def show(path):
    path = pathlib.Path(path)
    try:
        return path.relative_to(root).as_posix()
    except ValueError:
        home = pathlib.Path.home()
        try:
            return "~/" + path.relative_to(home).as_posix()
        except ValueError:
            return path.as_posix()


def run(*args, cwd=root):
    return subprocess.run(args, cwd=cwd, capture_output=True, text=True)


# Pins: one aeron=<version> line and "<jar>=<sha256>" lines.
pins = {}  # jar name -> sha256
releases = []
try:
    lines = (root / PIN).read_text().splitlines()
except FileNotFoundError:
    lines = None
    problems.append(f"{PIN} is missing")
for line in lines or []:
    line = line.strip()
    # sbe= and rusteron_aeron= are the upstream watch's, not Aeron jar pins.
    if not line or line.startswith(("#", "sbe=", "rusteron_aeron=")):
        continue
    if match := re.fullmatch(r"aeron=([0-9.]+)", line):
        releases.append(match.group(1))
    elif match := re.fullmatch(r"(aeron-[a-z0-9.-]+\.jar)=([0-9a-f]{64})", line):
        if match.group(1) in pins:
            problems.append(f"{PIN} pins {match.group(1)} twice")
        pins[match.group(1)] = match.group(2)
    else:
        problems.append(f"{PIN}: malformed line: {line}")
if lines is not None:
    if len(releases) != 1:
        problems.append(f"{PIN} must hold exactly one aeron=<version> line")
    else:
        versions.append((releases[0], PIN))
        for jar in (name.format(releases[0]) for name in REQUIRED):
            if jar not in pins:
                problems.append(f"{PIN} has no sha256 for {jar}")

# ergo-aeron: every one of its packages in Cargo.lock and in every other
# Cargo.lock in the tree (the samples' are gitignored and resolved by
# `just build`), located by cargo metadata. A crate another lock shares with
# Cargo.lock (same name, version and registry source) is the same package, so
# cargo is asked only about a lock resolving an ergo-aeron of its own; a sample
# lock merely stale after a version bump does not fail the check.
PRUNE = {"target", "aeron", "simple-binary-encoding", "node_modules"}
root_lock = root / "Cargo.lock"


def ignored_dirs():
    # A directory git ignores (tmp/, scratch copies of old checkouts) is not
    # part of the tree. A sample's own lock is an ignored file in a directory
    # git does not ignore, so it is still read. No git repo: nothing skipped.
    out = run("git", "ls-files", "--others", "--ignored", "--exclude-standard", "--directory", "-z")
    if out.returncode != 0:
        return set()
    return {(root / p).resolve() for p in out.stdout.split("\0") if p.endswith("/")}


def other_locks():
    ignored = ignored_dirs()
    for directory, dirs, files in os.walk(root):
        here = pathlib.Path(directory)
        dirs[:] = sorted(
            d
            for d in dirs
            if d not in PRUNE and not d.startswith(".") and (here / d).resolve() not in ignored
        )
        lock = pathlib.Path(directory) / "Cargo.lock"
        if "Cargo.lock" in files and lock != root_lock:
            yield lock


def key(name, version, source, lock):
    # Two path crates may share a name and version, so a path source is
    # keyed by the lock that resolves it.
    return (name, version, source or f"path in {show(lock)}")


def ergo_aeron_in(lock):
    try:
        packages = tomllib.loads(lock.read_text()).get("package", [])
    except (OSError, tomllib.TOMLDecodeError) as error:
        problems.append(f"cannot read {show(lock)}: {error}")
        return []
    return [
        key(p["name"], p["version"], p.get("source"), lock)
        for p in packages
        if is_ergo_aeron(p["name"])
    ]


located = {}  # crate key -> its Cargo.toml


def locate(lock, wanted):
    meta = run(
        "cargo", "metadata", "--format-version", "1", "--locked", "--offline",
        "--all-features", "--manifest-path", str(lock.parent / "Cargo.toml"),
    )
    if meta.returncode != 0:
        problems.append(
            f"cargo metadata --locked --offline failed for {show(lock)} (if a "
            "crate is not downloaded yet, run `cargo fetch --locked` there once):\n      "
            + meta.stderr.strip().replace("\n", "\n      ")
        )
        return
    found = {
        key(p["name"], p["version"], p["source"], lock): pathlib.Path(p["manifest_path"])
        for p in json.loads(meta.stdout)["packages"]
    }
    for crate in wanted:
        if crate in found:
            located[crate] = found[crate]
        else:
            problems.append(f"cargo metadata did not resolve {crate[0]} {crate[1]} from {show(lock)}")


locks = {}  # lock -> the ergo-aeron crates it resolves
if root_lock.is_file():
    locks[root_lock] = ergo_aeron_in(root_lock)
    if not locks[root_lock]:
        problems.append("Cargo.lock lists no ergo-aeron crate")
else:
    problems.append("Cargo.lock is missing")
for lock in other_locks():
    if crates := ergo_aeron_in(lock):
        locks[lock] = crates
users = {}  # crate key -> the locks resolving it
for lock, crates in locks.items():
    for crate in crates:
        users.setdefault(crate, []).append(show(lock))
    if wanted := [crate for crate in crates if crate not in located]:
        locate(lock, wanted)
for crate, lock_names in users.items():
    name, version, _ = crate
    if crate not in located:
        continue  # its lock's failure is already a problem
    stamp = located[crate].parent / "aeron" / "version.txt"
    if stamp.is_file():
        versions.append((stamp.read_text().strip(), f"{name} {version} ({', '.join(lock_names)}): {show(stamp)}"))
    elif name in BUNDLING:
        problems.append(f"{name} {version} has no {show(stamp)} to read its Aeron version from")
root_crates = locks.get(root_lock, [])
if (
    root_crates
    and all(crate in located for crate in root_crates)
    and not any((located[crate].parent / "aeron" / "version.txt").is_file() for crate in root_crates)
):
    problems.append("no ergo-aeron crate in Cargo.lock bundles Aeron (aeron/version.txt)")

# Cached jars: the tests load these.
cached = sorted((root / "target" / "aeron-jars").glob("*/*.jar"))
for jar in cached:
    if jar.name not in pins:
        problems.append(f"{show(jar)} has no sha256 in {PIN}")
    elif hashlib.sha256(jar.read_bytes()).hexdigest() != pins[jar.name]:
        problems.append(f"{show(jar)} does not match its sha256 in {PIN}")

distinct = sorted({v for v, _ in versions})
if len(distinct) > 1:
    problems.append("Aeron versions disagree: " + ", ".join(distinct))
if problems:
    print(f"{NAME}: FAIL")
    for version, source in versions:
        print(f"  version {version:<10} {source}")
    for problem in problems:
        print(f"  - {problem}")
    sys.exit(1)
print(f"{NAME}: PASS (Aeron {distinct[0]}; {len(versions)} versions agree; {len(cached)} cached jars match)")
for version, source in versions:
    print(f"  version {version:<10} {source}")
PY
