#!/usr/bin/env bash
# time.sh OUT_DIR CPU [ROUNDS]: times every arm of every program beside this script, on one CPU that nothing else uses.
# One process per arm, program and round; the order of the programs reverses every round. Two files in OUT_DIR:
#   runs-1000.tsv  batch means: a sample is the mean of 1,000 calls
#   runs-1.tsv     single calls: every sample carries the clock's own cost, the arm `clock/empty`
# A row: program round arm n min p50 p99 p99.99 max (ns) timer_interrupts other_interrupts steal_ticks
set -euo pipefail
mkdir -p "$1"
out=$(cd "$1" && pwd) cpu=$2 rounds=${3:-10}
cd "$(dirname "$0")"
[ ! -e "$out/runs-1.tsv" ] || { echo "$out has results" >&2; exit 2; }
sha256sum -c --quiet SHA256SUMS
java=(java --add-opens java.base/jdk.internal.misc=ALL-UNNAMED --add-exports java.base/jdk.internal.misc=ALL-UNNAMED
  -Xms256m -Xmx256m -XX:+UseSerialGC -XX:-UsePerfData -cp java Bench)
{ uname -a; lscpu; cat /proc/cmdline; uptime; java -version 2>&1; cat BUILD; } > "$out/conditions.txt"

irqs() { awk -v c="$cpu" 'NR==1 { for (i = 1; i <= NF; i++) if ($i == "CPU" c) k = i + 1; next }
  { v = $k + 0; if ($0 ~ /timer/) t += v; else o += v } END { print t + 0, o + 0 }' /proc/interrupts; }
steal() { awk -v c="cpu$cpu" '$1 == c { print $9 }' /proc/stat; }
run() { if [ "$1" = java ]; then taskset -c "$cpu" "${java[@]}"; else taskset -c "$cpu" "./$1"; fi; }
one() {   # program round arm batch samples
  local i0 i1 s0 s1 row
  read -r -a i0 <<< "$(irqs)"; s0=$(steal)
  row=$(ARM=$3 BATCH=$4 SAMPLES=$5 run "$1" | awk -F'\t' -v a="$3" '$1 == a')
  read -r -a i1 <<< "$(irqs)"; s1=$(steal)
  printf '%s\t%s\t%s\t%s\t%s\t%s\n' "$1" "$2" "$row" $((i1[0] - i0[0])) $((i1[1] - i0[1])) $((s1 - s0)) >> "$out/runs-$4.tsv"
}
programs=()
for p in ergo-old ergo cpp cpp-no-checks java; do
  [ -e "$p" ] || continue
  programs+=("$p")
  # A short pass names the arms; every program checks its answers in it.
  BATCH=1 SAMPLES=10 run "$p" | awk -F'\t' 'NF == 7 && $1 != "arm" { print $1 }' > "$out/arms-$p.txt"
  test -s "$out/arms-$p.txt"
done
for ((r = 1; r <= rounds; r++)); do
  for ((i = 0; i < ${#programs[@]}; i++)); do
    p=${programs[r % 2 ? i : ${#programs[@]} - 1 - i]}
    while read -r arm; do
      one "$p" "$r" "$arm" 1000 20000
      one "$p" "$r" "$arm" 1 1000000
    done < "$out/arms-$p.txt"
  done
  echo "round $r of $rounds done $(date -u +%T)"
done
uptime >> "$out/conditions.txt"
want=$(($(cat "$out"/arms-*.txt | wc -l) * rounds))
for b in 1 1000; do
  got=$(awk -F'\t' 'NF == 12' "$out/runs-$b.tsv" | wc -l)
  echo "batch $b: $got rows of $want"
  [ "$got" -eq "$want" ]
done
