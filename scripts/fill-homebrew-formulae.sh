#!/usr/bin/env bash
# Writes the Homebrew formulae of a release: packaging/homebrew/*.rb with the
# version and the sha256 of each archive filled in. Reads local files only and
# publishes nothing.
# Usage: fill-homebrew-formulae.sh <assets-dir> <version> <out-dir>
set -euo pipefail

[ $# -eq 3 ] || { echo "usage: $0 <assets-dir> <version> <out-dir>" >&2; exit 2; }
assets=$1 version=$2 out=$3
templates=$(cd "$(dirname "$0")/../packaging/homebrew" && pwd)
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "not a version (0.1.2, no v): $version" >&2; exit 2; }

mkdir -p "$out"
for tool in ergo-aeron-tools sbe-inspect; do
    text=$(<"$templates/$tool.rb")
    text=${text//@VERSION@/$version}
    for triple in aarch64-apple-darwin aarch64-unknown-linux-gnu x86_64-unknown-linux-gnu; do
        file=$assets/$tool-$triple.tar.gz
        sum=$(sha256sum "$file" | cut -d' ' -f1)
        published=$(cut -d' ' -f1 "$file.sha256")
        [ "$sum" = "$published" ] || { echo "checksum mismatch: $file" >&2; exit 1; }
        text=${text//"@SHA256_$triple@"/$sum}
    done
    if grep -qE '@[A-Za-z0-9_-]+@' <<<"$text"; then
        echo "unfilled field in $tool.rb" >&2
        exit 1
    fi
    printf '%s\n' "$text" >"$out/$tool.rb"
    echo "wrote $out/$tool.rb"
done

cat <<'NOTES'

Nothing was published. Once the tap mimran1980/homebrew-tap exists, copy these
files into its Formula/ directory, and only then add the install lines to the
READMEs and the book:
  brew install mimran1980/tap/ergo-aeron-tools
  brew install mimran1980/tap/sbe-inspect
NOTES
