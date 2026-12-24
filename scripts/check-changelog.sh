#!/usr/bin/env bash
# The top section of the changelog stays easy to read: no line over 100
# characters (link addresses aside) and no bullet of more than two lines.
set -euo pipefail

awk '
  function bad(why) { printf "%s:%d: %s\n", FILENAME, FNR, why; failed = 1 }
  /^## / && ++section > 1 { exit }
  !section || /^\[[^]]+\]: / { next }
  length($0) > 100 { bad("over 100 characters") }
  { bullet = /^ *- / ? 1 : bullet && /^ / ? bullet + 1 : 0 }
  bullet == 3 { bad("bullet of three lines: split it into nested bullets") }
  END { exit failed }
' "${1:-CHANGELOG.md}"
