#!/usr/bin/env python3
"""Exercise --check on a temporary text copy of the real generated Car codec."""
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts/generate-speed-snippets.py"
SOURCE = (ROOT / "sbe/tests/golden/car_example.rs").read_text()


def check(path, text, expected, diagnostic):
    path.write_text(text)
    result = subprocess.run([sys.executable, "-I", SCRIPT, "--check", "--golden", path],
                            capture_output=True, text=True)
    output = (result.stdout + result.stderr).strip()
    print(f"{path.name}: exit {result.returncode}, {output}")
    if result.returncode != expected or diagnostic not in output:
        sys.exit(f"expected exit {expected} and {diagnostic!r}")


with tempfile.TemporaryDirectory() as tmp:
    copy = Path(tmp) / "car_example.txt"
    check(copy, "\n\n" + SOURCE, 0, "PASS")
    check(copy, SOURCE.replace("items.zip(blocks)", "items.zip(other_blocks)"), 1, "is stale")
    check(copy, SOURCE.replace("fn add_all<", "fn renamed<"), 1, "add_all: expected one item, found 0")
