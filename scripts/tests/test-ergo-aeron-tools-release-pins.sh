#!/usr/bin/env bash
# The ergo-aeron-tools release build must stay pinned and independent per platform:
# the container image's Debian base carries a tag and a digest, the Linux
# build installs a pinned, checksum-verified rustup-init rather than piping
# a script into sh, the image carries LICENSE and the arm64 libatomic, and a
# failed macOS build blocks neither the Linux uploads nor the image.
set -euo pipefail

repo_root=$(cd "$(dirname "$0")/../.." && pwd)
dockerfile="$repo_root/k8s/ergo-aeron-tools/Dockerfile"
build_script="$repo_root/scripts/build-ergo-aeron-tools-release.sh"
workflow="$repo_root/.github/workflows/binaries.yml"

fail() {
    echo "test-ergo-aeron-tools-release-pins: $1" >&2
    exit 1
}

# The lines of one top-level job of the workflow.
job() {
    awk -v name="  $1:" '
        $0 == name { on = 1; next }
        on && /^  [a-z]/ { exit }
        on { print }
    ' "$workflow"
}

# Every Debian reference is tag plus digest, and there is at least one.
debian=$(grep -n 'debian:' "$dockerfile" | grep -v '^[0-9]*: *#' || true)
[[ -n "$debian" ]] || fail "no debian base in $dockerfile"
unpinned=$(grep -v 'debian:trixie-slim@sha256:[0-9a-f]\{64\}' <<<"$debian" || true)
[[ -z "$unpinned" ]] || fail "debian base without tag and digest: $unpinned"

# No script piped into a shell; a pinned rustup-init verified by checksum.
if grep -n -E -e 'sh\.rustup\.rs' -e '\|[[:space:]]*sh([[:space:]]|$)' "$build_script"; then
    fail "$build_script pipes a download into sh"
fi
grep -q '^ *rustup_version=[0-9][0-9.]*$' "$build_script" || fail "rustup-init is not a pinned version"
grep -q 'sha256sum -c' "$build_script" || fail "rustup-init is not checksum-verified"

# LICENSE and libatomic in the image; the workflow puts LICENSE in its context.
grep -q '^COPY LICENSE ' "$dockerfile" || fail "the image does not copy LICENSE"
grep -q 'libatomic1' "$dockerfile" || fail "the image does not install libatomic1"
grep -q 'context/LICENSE' "$workflow" || fail "the workflow does not put LICENSE in the image context"

# macOS builds in its own job; the image needs only the Linux one; the upload
# runs after a failed macOS build and checks the Linux result itself (the test
# policy allows only `if: always()` in a workflow).
grep -q '^  build-macos:' "$workflow" || fail "no separate build-macos job"
grep -q '^  build-linux:' "$workflow" || fail "no build-linux job"
needs=$(job image | grep '^    needs:' || true)
[[ "$needs" == "    needs: build-linux" ]] || fail "image job needs: '$needs', want build-linux only"
upload=$(job upload)
grep -q '^    if: always()$' <<<"$upload" || fail "upload job does not run after a failed macOS build"
grep -q '"\$LINUX" = success' <<<"$upload" || fail "upload job does not require the Linux build"
echo "test-ergo-aeron-tools-release-pins: PASS"
