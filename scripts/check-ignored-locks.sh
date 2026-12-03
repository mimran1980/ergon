#!/usr/bin/env bash
# Gitignored Cargo.locks (samples/*, sbe/fuzz, sbe/miri-fixtures, ...) persist
# locally while CI resolves them fresh, so a local gate can fail on a lock CI
# never sees. A lock is stale when a registry crate it shares with the
# committed root Cargo.lock is locked older on the same semver line, or the
# same crate version resolves a dependency to a semver line the root lock does
# not have. Runs in well under a second, before any build.
#
# This is a root-lock parity heuristic, not full Cargo freshness. It does not
# check crates that exist only in the nested lock, git or path sources, or
# whether a manifest and its lock agree.
set -euo pipefail

usage() {
    cat <<'USAGE'
usage: check-ignored-locks.sh [ROOT]

Fails when a gitignored Cargo.lock next to a tracked Cargo.toml lags the
committed root Cargo.lock: a shared registry crate locked to an older version
on the same semver line, or the same crate version resolving a dependency to a
semver line the root lock does not have.

ROOT defaults to the repository root (the parent directory of this script).

This is a root-lock parity heuristic, not full Cargo freshness: crates that
exist only in the nested lock, git or path sources and manifest-versus-lock
agreement are not checked.
USAGE
}

case "${1:-}" in
    -h | --help)
        usage
        exit 0
        ;;
esac

root=${1:-$(cd "$(dirname "$0")/.." && pwd)}

python3 - "$root" <<'PY'
import pathlib, shlex, subprocess, sys, tomllib

root = pathlib.Path(sys.argv[1])


def die(message):
    print(f"check-ignored-locks: {message}", file=sys.stderr)
    sys.exit(2)


def pre_key(pre):
    """SemVer 2.0.0 section 11: pre-release identifiers compare left to right,
    numeric identifiers compare as integers and rank below alphanumeric ones, a
    longer identifier list wins when the preceding ones are equal, and a
    version without a pre-release outranks any pre-release of the same core
    version."""
    if not pre:
        return (1, ())
    identifiers = []
    for part in pre.split("."):
        if part.isdigit():
            identifiers.append((0, int(part), ""))
        else:
            identifiers.append((1, 0, part))
    return (0, tuple(identifiers))


def parse(version):
    core, _, pre = version.split("+")[0].partition("-")
    try:
        nums = tuple(int(part) for part in core.split("."))
    except ValueError:
        die(f"malformed version: {version}")
    return nums, pre_key(pre)


def line(version):
    nums = parse(version)[0]
    major = nums[0] if nums else 0
    minor = nums[1] if len(nums) > 1 else 0
    return nums[:1] if major else nums[:2] if minor else nums[:3]


def show(key):
    # A 0.0.z crate is its own line: 0.0.5, not 0.0.5.x.
    text = ".".join(map(str, key))
    return text if len(key) == 3 else text + ".x"


def load(path):
    try:
        with path.open("rb") as handle:
            packages = tomllib.load(handle).get("package", [])
    except FileNotFoundError:
        die(f"missing lock file: {path}")
    except tomllib.TOMLDecodeError as error:
        die(f"cannot parse {path}: {error}")
    versions = {}
    for package in packages:
        versions.setdefault(package["name"], []).append(package["version"])
    crates = {}
    for package in packages:
        if not package.get("source", "").startswith(("registry+", "sparse+")):
            continue
        edges = {}
        for dep in package.get("dependencies", []):
            name, _, rest = dep.partition(" ")
            for version in [rest.split(" ")[0]] if rest else versions.get(name, []):
                edges.setdefault(name, set()).add(line(version))
        key = (package["name"], package["source"], line(package["version"]))
        crates[key] = (package["version"], edges)
    return crates


try:
    listed = subprocess.run(
        ["git", "-C", str(root), "ls-files", "-z", "--", "*Cargo.toml", "*Cargo.lock"],
        check=True, capture_output=True, text=True,
    )
except FileNotFoundError:
    die("git is not installed")
except subprocess.CalledProcessError as error:
    detail = (error.stderr or "").strip() or f"exit status {error.returncode}"
    die(f"git failed in {root}: {detail}")

tracked = set(listed.stdout.split("\0"))
reference = load(root / "Cargo.lock")
checked = 0
failed = False
for manifest in sorted(
    path
    for path in tracked
    if "/" in path and pathlib.PurePosixPath(path).name == "Cargo.toml"
):
    lock = manifest[: -len("Cargo.toml")] + "Cargo.lock"
    if lock in tracked or not (root / lock).is_file():
        continue
    checked += 1
    problems = []
    for key, (version, edges) in sorted(load(root / lock).items()):
        if key not in reference:
            continue
        name = key[0]
        ref_version, ref_edges = reference[key]
        if parse(version) < parse(ref_version):
            problems.append(f"{name} {version} is older than {ref_version} in Cargo.lock")
        elif version == ref_version:
            for dep in sorted(edges.keys() & ref_edges.keys()):
                # A nested lock that resolves fewer lines than the root lock is
                # not stale: only a line the root lock does not have is.
                if not edges[dep].issubset(ref_edges[dep]):
                    have = ", ".join(map(show, sorted(edges[dep] - ref_edges[dep])))
                    want = ", ".join(map(show, sorted(ref_edges[dep])))
                    problems.append(
                        f"{name} {version} depends on {dep} {have}, in Cargo.lock on {dep} {want}"
                    )
    if problems:
        failed = True
        print(f"check-ignored-locks: FAIL: stale lock {lock} (gitignored, CI resolves it fresh)")
        for problem in problems:
            print(f"  {problem}")
        print(f"  fix: cargo update --manifest-path {shlex.quote(manifest)}")
if failed:
    sys.exit(1)
print(f"check-ignored-locks: PASS ({checked} ignored locks)")
PY
