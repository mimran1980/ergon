#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# irq-affinity.sh -- keep every NIC interrupt on the IRQ CPU and every NIC's
# interrupt delays at 0. Runs until stopped: ENA puts each queue's interrupt
# back on a CPU of its own and turns adaptive moderation on again whenever the
# interface comes up (a reset, `ethtool -G` or `-L`, an ENI move), so once at
# boot is not enough. It writes only what differs.
#
#   node/irq-affinity.sh           check every INTERVAL seconds
#   node/irq-affinity.sh --once    one pass; exit 1 if anything could not be set
#
# Env knobs (all optional):
#   IRQ_CPU     default 1: the kept CPU or CPUs (a list), inside
#               reservedSystemCPUs and outside sharedCpus. An isolated CPU is
#               refused: it is a hot one
#   NETDEVS     default every interface with a device (ens5, eth0, ...)
#   INTERVAL    default 5 (seconds)
#   SYS, PROC   default /sys, /proc (tests)
set -euo pipefail

irq_cpu=${IRQ_CPU:-1}
sys=${SYS:-/sys}
proc=${PROC:-/proc}

failed=0 said=""
complain() { # once per message: a pass runs every few seconds
    failed=1
    [[ "$said" == *"|$1|"* ]] || echo "irq-affinity: $1" >&2
    said="$said|$1|"
}

pin() { # pin NETDEV: each interrupt that has a handler, onto IRQ_CPU
    local irq list
    for irq in "$sys/class/net/$1/device/msi_irqs"/*; do
        irq=${irq##*/}
        # No directory: no handler (the interface was never up), nothing fires.
        list=$proc/irq/$irq/smp_affinity_list
        [[ -e "$list" && "$(<"$list")" != "$irq_cpu" ]] || continue
        if echo "$irq_cpu" 2>/dev/null >"$list"; then
            echo "$1: irq $irq moved to CPU $irq_cpu"
        else
            complain "$1: cannot move irq $irq to CPU $irq_cpu"
        fi
    done
}

undelay() { # undelay NETDEV: turn off each moderation setting that is on
    local now want=()
    now=$(ethtool -c "$1" 2>/dev/null) || return 0 # the driver has none
    if grep -q '^Adaptive RX: on' <<<"$now"; then want+=(adaptive-rx off); fi
    if grep -Eq '^rx-usecs:[[:space:]]*[1-9]' <<<"$now"; then want+=(rx-usecs 0); fi
    if grep -Eq '^tx-usecs:[[:space:]]*[1-9]' <<<"$now"; then want+=(tx-usecs 0); fi
    ((${#want[@]})) || return 0
    if ethtool -C "$1" "${want[@]}"; then
        echo "$1: set ${want[*]}"
    else
        complain "$1: cannot set ${want[*]}"
    fi
}

pass() {
    local dev devs=()
    read -ra devs <<<"${NETDEVS:-}"
    if ((${#devs[@]} == 0)); then
        for dev in "$sys"/class/net/*/device; do
            dev=${dev%/device}
            devs+=("${dev##*/}")
        done
    fi
    for dev in "${devs[@]}"; do
        pin "$dev"
        undelay "$dev"
    done
}

cpus() { # cpus LIST: 0,2-3 as one number a line
    local range
    for range in ${1//,/ }; do seq "${range%-*}" "${range#*-}"; done
}

# Exit 2: a set-up error that a restart does not cure (irq-affinity.service).
command -v ethtool >/dev/null || { echo "irq-affinity: ethtool is not installed" >&2; exit 2; }
isolated=$(cat "$sys/devices/system/cpu/isolated" 2>/dev/null || true)
hot=$(comm -12 <(cpus "$irq_cpu" | sort) <(cpus "$isolated" | sort))
if [[ -n "$hot" ]]; then
    echo "irq-affinity: IRQ_CPU=$irq_cpu is on isolated CPUs ($isolated): name a reserved CPU instead" >&2
    exit 2
fi
if [[ "${1:-}" == "--once" ]]; then
    pass
    exit "$failed"
fi
while :; do
    pass
    sleep "${INTERVAL:-5}"
done
