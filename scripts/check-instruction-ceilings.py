#!/usr/bin/env python3
"""Fail when a generated SBE hot method executes more instructions than its recorded ceiling.

Builds fast_groups_bench with and without LTO, counts each arm's instructions per operation
under Callgrind, and compares the counts with sbe/benchmarks/instruction-ceilings.tsv for
this machine's architecture. Any rise fails, and so does an arm without a ceiling or a
ceiling without an arm. The counts depend on the compiler (rust-toolchain.toml pins it), on
the C library's memcpy and on Valgrind, so the ceilings hold on Ubuntu 24.04, which CI runs.

    check-instruction-ceilings.py             measure and judge
    check-instruction-ceilings.py --tighten   also record lower counts and new arms; it never
                                              raises a ceiling: that needs the owner's yes
    check-instruction-ceilings.py --measured FILE --arch ARCH   judge saved counts
"""

import argparse
import concurrent.futures
import os
import pathlib
import platform
import re
import shutil
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
CEILINGS = ROOT / "sbe/benchmarks/instruction-ceilings.tsv"
PROFILES = ("lto", "no-lto")
RUNS = (1_000, 3_000)


def build(profile, out):
    env = dict(
        os.environ,
        CARGO_TARGET_DIR=str(out / profile / "target"),
        CARGO_PROFILE_BENCH_LTO="true" if profile == "lto" else "false",
        CARGO_PROFILE_BENCH_CODEGEN_UNITS="1",
        CARGO_TERM_COLOR="never",  # CI sets `always`, and the search below reads plain text
    )
    command = "cargo bench -p ergo-sbe-benchmarks --bench fast_groups_bench --no-run".split()
    log = subprocess.run(command, cwd=ROOT, env=env, stderr=subprocess.PIPE, text=True)
    binary = re.search(r"Executable .*\((.*)\)", log.stderr)
    if log.returncode or not binary:
        sys.exit(f"error: the {profile} build failed\n{log.stderr}")
    return ROOT / binary[1]


def callgrind(binary, arm, runs):
    env = dict(os.environ, FAST_GROUPS_ARM=arm, FAST_GROUPS_COUNT=str(runs))
    command = ["valgrind", "--tool=callgrind", "--callgrind-out-file=/dev/null", str(binary)]
    done = subprocess.run(command, env=env, capture_output=True, text=True)
    count = re.search(r"Collected : (\d+)", done.stderr)
    if done.returncode or not count or f"ran {arm}" not in done.stdout.splitlines():
        sys.exit(f"error: callgrind did not measure {arm}\n{done.stderr}")
    return int(count[1])


def measure(out):
    """{(profile, arm): instructions per operation}; two run lengths cancel the set-up."""
    if platform.system() != "Linux" or not shutil.which("valgrind"):
        sys.exit("error: this gate needs Linux and Valgrind; it does not fall back to timing")
    counts = {}
    for profile in PROFILES:
        binary = build(profile, out)
        listing = subprocess.run(
            [binary], env=dict(os.environ, FAST_GROUPS_COUNT="1"), capture_output=True, text=True, check=True
        )
        arms = [line[4:] for line in listing.stdout.splitlines() if line.startswith("ran ")]
        with concurrent.futures.ThreadPoolExecutor(len(os.sched_getaffinity(0))) as pool:
            few, many = (list(pool.map(lambda arm, n=n: callgrind(binary, arm, n), arms)) for n in RUNS)
        for arm, low, high in zip(arms, few, many):
            counts[profile, arm] = round((high - low) / (RUNS[1] - RUNS[0]))
    return counts


def read_ceilings(path):
    """(comment lines, column names, {arm: {column: ceiling or None}})"""
    lines = path.read_text().splitlines()
    notes = [line for line in lines if line.startswith("#")]
    header, *rows = [line.split("\t") for line in lines if line and not line.startswith("#")]
    table = {}
    for arm, *cells in rows:
        if len(cells) != len(header) - 1 or arm in table:
            sys.exit(f"error: {path}: bad or repeated row {arm}")
        table[arm] = {c: None if v == "-" else int(v) for c, v in zip(header[1:], cells)}
    return notes, header[1:], table


def judge(counts, table, arch):
    failures = []
    for (profile, arm), count in sorted(counts.items(), key=lambda item: (item[0][1], item[0][0])):
        ceiling = table.get(arm, {}).get(f"{arch}-{profile}")
        floor = counts.get((profile, f"{arm.rsplit('/', 1)[0]}/handwritten"))
        by_hand = f"{count / floor:6.2f}x by hand" if floor else ""
        if ceiling is None:
            verdict = "FAIL: no ceiling (add it with --tighten)"
        elif count > ceiling:
            verdict = f"FAIL: {count - ceiling} over"
        else:
            verdict = f"{ceiling - count} under: lower it with --tighten" if count < ceiling else "ok"
        if verdict.startswith("FAIL"):
            failures.append(arm)
        print(f"{arm:34} {profile:7} {count:6} ceiling {ceiling if ceiling is not None else '-':>6} {by_hand:16} {verdict}")
    for arm, row in table.items():
        for profile in PROFILES:
            if row[f"{arch}-{profile}"] is not None and (profile, arm) not in counts:
                print(f"{arm:34} {profile:7} FAIL: it has a ceiling but was not measured")
                failures.append(arm)
    return failures


def tighten(counts, notes, columns, table, arch, path):
    for (profile, arm), count in counts.items():
        row = table.setdefault(arm, dict.fromkeys(columns))
        column = f"{arch}-{profile}"
        row[column] = count if row[column] is None else min(row[column], count)
    rows = ["\t".join(["arm", *columns])] + [
        "\t".join([arm, *("-" if table[arm][c] is None else str(table[arm][c]) for c in columns)])
        for arm in sorted(table)
    ]
    path.write_text("\n".join(notes + rows) + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--tighten", action="store_true")
    parser.add_argument("--measured", type=pathlib.Path)
    parser.add_argument("--arch", default={"arm64": "aarch64"}.get(platform.machine(), platform.machine()))
    parser.add_argument("--ceilings", type=pathlib.Path, default=CEILINGS)
    args = parser.parse_args()

    notes, columns, table = read_ceilings(args.ceilings)
    if f"{args.arch}-{PROFILES[0]}" not in columns:
        sys.exit(f"error: no ceilings for {args.arch}")
    if args.measured:
        rows = (line.split("\t") for line in args.measured.read_text().splitlines())
        counts = {(profile, arm): int(count) for profile, arm, count in rows}
    else:
        out = ROOT / "target/instruction-ceilings"
        counts = measure(out)
        saved = "".join(f"{profile}\t{arm}\t{count}\n" for (profile, arm), count in counts.items())
        (out / "measured.tsv").write_text(saved)
    if args.tighten:
        tighten(counts, notes, columns, table, args.arch, args.ceilings)
        _, _, table = read_ceilings(args.ceilings)
    failures = judge(counts, table, args.arch)
    if failures:
        sys.exit(
            f"\nFAIL: {len(failures)} of {len(counts)} counts on {args.arch}. Find the cause in the assembly and fix it."
            "\nRaising a ceiling needs the owner's yes."
        )
    print(f"\nPASS: {len(counts)} counts on {args.arch} at or below their ceilings")


if __name__ == "__main__":
    main()
