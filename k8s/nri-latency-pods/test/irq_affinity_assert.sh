#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# node/irq-affinity.sh against a made-up /sys and /proc and a stand-in
# ethtool: one pass sets what a NIC reset undid, and a second changes nothing.
set -euo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }

tmp=$(mktemp -d)
mkdir -p "$tmp"/{bin,state} "$tmp"/sys/class/net/{lo,ens5/device/msi_irqs,ens6/device/msi_irqs} "$tmp"/proc/irq/{40,41}
touch "$tmp"/sys/class/net/ens5/device/msi_irqs/{40,41} "$tmp"/sys/class/net/ens6/device/msi_irqs/57
cat >"$tmp/bin/ethtool" <<'FAKE'
#!/usr/bin/env bash
# `-c IF` prints the settings kept in $STATE/IF; `-C IF name value...` changes them.
f=$STATE/$2
[[ -e $f ]] || exit 1
if [[ $1 == -c ]]; then cat "$f"; exit; fi
echo "$*" >>"$STATE/calls"
shift 2
while (($#)); do
    case $1 in
        adaptive-rx) new="Adaptive RX: $2  TX: n/a" old='^Adaptive RX:.*' ;;
        *) new="$1:	$2" old="^$1:.*" ;;
    esac
    sed "s|$old|$new|" "$f" >"$f.new" && mv "$f.new" "$f"
    shift 2
done
FAKE
chmod +x "$tmp/bin/ethtool"
export STATE=$tmp/state PATH="$tmp/bin:$PATH" SYS=$tmp/sys PROC=$tmp/proc IRQ_CPU=1

reset_nic() { # what ENA leaves after a reset: queue i on CPU i, moderation on
    echo 0 >"$tmp/proc/irq/40/smp_affinity_list"
    echo 3 >"$tmp/proc/irq/41/smp_affinity_list"
    printf 'Coalesce parameters for ens5:\nAdaptive RX: on  TX: n/a\nrx-usecs:\t20\nrx-frames:\tn/a\ntx-usecs:\t64\n' >"$STATE/ens5"
}
once() { bash "$HERE/../node/irq-affinity.sh" --once; }

reset_nic
# ens6 was never up: a vector with no /proc/irq directory, no settings to read.
once || fail "a pass that could set everything exits non-zero"
for irq in 40 41; do
    [[ $(<"$tmp/proc/irq/$irq/smp_affinity_list") == 1 ]] || fail "irq $irq was left where it was"
done
grep -q '^Adaptive RX: off' "$STATE/ens5" || fail "adaptive moderation is still on"
grep -q '^rx-usecs:.0$' "$STATE/ens5" || fail "the RX delay is still on"
grep -q '^tx-usecs:.0$' "$STATE/ens5" || fail "the TX delay is still on"

out=$(once)
[[ -z "$out" && $(wc -l <"$STATE/calls") -eq 1 ]] || fail "a second pass changed something: $out"

# The kept CPU must not be a hot one: the default, 1, is where only CPU 0 (or 0
# and its SMT sibling) is reserved.
mkdir -p "$SYS/devices/system/cpu"
echo 1-3,5-7 >"$SYS/devices/system/cpu/isolated"
echo 4 >"$tmp/proc/irq/40/smp_affinity_list"
for cpu in 1 0,2 6; do
    if out=$(IRQ_CPU=$cpu once 2>&1); then fail "IRQ_CPU=$cpu is isolated and was accepted"; fi
    grep -q "IRQ_CPU=$cpu" <<<"$out" || fail "the refusal does not name IRQ_CPU=$cpu: $out"
    [[ $(<"$tmp/proc/irq/40/smp_affinity_list") == 4 ]] || fail "an interrupt was moved to isolated CPU $cpu"
done
IRQ_CPU=0,4 once >"$tmp/log" || fail "IRQ_CPU=0,4 is not isolated and was refused"
echo >"$SYS/devices/system/cpu/isolated"
once >"$tmp/log" || fail "nothing is isolated and CPU 1 was refused"

# Left running, it repairs what the next reset undoes.
INTERVAL=0.1 bash "$HERE/../node/irq-affinity.sh" >"$tmp/log" &
pid=$!
reset_nic
for _ in $(seq 100); do
    grep -q '^rx-usecs:.0$' "$STATE/ens5" && [[ $(<"$tmp/proc/irq/41/smp_affinity_list") == 1 ]] && break
    sleep 0.1
done
kill "$pid"
grep -q '^rx-usecs:.0$' "$STATE/ens5" || fail "not repaired after a reset: $(cat "$tmp/log")"
[[ $(<"$tmp/proc/irq/41/smp_affinity_list") == 1 ]] || fail "irq 41 not moved back after a reset"

# What cannot be set is an error, not a silent pass.
mkdir "$tmp/proc/irq/57"
echo 0 >"$tmp/proc/irq/57/smp_affinity_list"
chmod a-w "$tmp/proc/irq/57/smp_affinity_list"
if [[ $(id -u) -ne 0 ]] && once 2>/dev/null; then fail "an interrupt that cannot be moved went unnoticed"; fi

echo "irq_affinity_assert: PASS"
