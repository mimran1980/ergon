// SPDX-License-Identifier: Apache-2.0

package config

import (
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"strconv"
	"strings"

	"github.com/mimran1980/ergon/k8s/nri-shared-cpus/internal/cpuset"
)

// Status is the outcome of one check.
type Status int

// The check outcomes. Skip means the check had nothing to look at (no
// exclusive CPUs were given); it is never a pass.
const (
	Pass Status = iota
	Fail
	Skip
)

// String is PASS, FAIL or SKIP.
func (s Status) String() string {
	switch s {
	case Pass:
		return "PASS"
	case Fail:
		return "FAIL"
	default:
		return "SKIP"
	}
}

// Check is one named hot-node check. Evaluate returns every check in the
// order to fix them: the first failure is the one to fix first.
type Check struct {
	// Name is the stable check name (a failed check is named in the pod's
	// message).
	Name   string
	Status Status
	// Observed is what the node showed. A passing check still has one.
	Observed string
	// Expected is what the contract needs.
	Expected string
	// Fix is what to change. Empty for a pass.
	Fix string
	// Detail is the full refusal text for the plugin log. A failed check's
	// Detail is what Report.Refusals and ContractError.Error join.
	Detail string
}

func passCheck(name, observed, expected string) Check {
	return Check{Name: name, Status: Pass, Observed: observed, Expected: expected}
}

// failCheck is a failed check whose observation is its refusal text.
func failCheck(name, detail, expected, fix string) Check {
	return Check{Name: name, Status: Fail, Observed: detail, Expected: expected, Fix: fix, Detail: detail}
}

// agreeCheck is a check that two sources agree: msg is empty when they do.
func agreeCheck(name, msg, expected, fix string) Check {
	if msg == "" {
		return passCheck(name, "agrees", expected)
	}
	return failCheck(name, msg, expected, fix)
}

// kubeletChecks are the checks of the kubelet's own configuration.
func kubeletChecks(body kubeletBody, reserved, shared cpuset.Set) []Check {
	var out []Check
	const policyWant = `cpuManagerPolicy: "static"`
	if body.CPUManagerPolicy != "static" {
		observed := fmt.Sprintf("cpuManagerPolicy: %q", body.CPUManagerPolicy)
		if body.CPUManagerPolicy == "" {
			observed = "cpuManagerPolicy unset (the default, none)"
		}
		out = append(out, Check{Name: "cpu-manager-policy", Status: Fail, Observed: observed, Expected: policyWant,
			Fix:    "set cpuManagerPolicy: static in the kubelet config, drain the node and restart the kubelet",
			Detail: fmt.Sprintf("cpuManagerPolicy is %q, want static", body.CPUManagerPolicy)})
	} else {
		out = append(out, passCheck("cpu-manager-policy", `cpuManagerPolicy: "static"`, policyWant))
	}
	const quotaWant = "cpuCFSQuota not false"
	if body.CPUCFSQuota != nil && !*body.CPUCFSQuota {
		out = append(out, failCheck("cpu-cfs-quota", "cpuCFSQuota disabled", quotaWant,
			"remove cpuCFSQuota: false from the kubelet config and restart the kubelet"))
	} else {
		observed := "cpuCFSQuota unset (the default, true)"
		if body.CPUCFSQuota != nil {
			observed = "cpuCFSQuota: true"
		}
		out = append(out, passCheck("cpu-cfs-quota", observed, quotaWant))
	}
	const gate = "DisableCPUQuotaWithExclusiveCPUs"
	const gateWant = gate + " not false"
	if v, ok := body.FeatureGates[gate]; ok && !v {
		out = append(out, failCheck("exclusive-cpu-quota-gate", gate+" is false", gateWant,
			"remove the "+gate+": false feature gate from the kubelet config and restart the kubelet"))
	} else if ok {
		out = append(out, passCheck("exclusive-cpu-quota-gate", gate+": true", gateWant))
	} else {
		out = append(out, passCheck("exclusive-cpu-quota-gate", gate+" unset (the default)", gateWant))
	}
	return append(out, reservedSetCheck(reserved, shared))
}

// reservedSetCheck is "every shared CPU is in reservedSystemCPUs".
func reservedSetCheck(reserved, shared cpuset.Set) Check {
	reservedWant := fmt.Sprintf("shared CPUs %s inside reservedSystemCPUs", shared)
	if !shared.IsSubsetOf(reserved) {
		return failCheck("reserved-set",
			fmt.Sprintf("reserved-set mismatch: shared %s is outside reservedSystemCPUs %s", shared, reserved), reservedWant,
			"add the shared CPUs to reservedSystemCPUs in the kubelet config, or change sharedCpus in the plugin config")
	}
	return passCheck("reserved-set",
		fmt.Sprintf("shared %s inside reservedSystemCPUs %s", shared, reserved), reservedWant)
}

// sharedCPUChecks are the checks of the shared CPUs against the kernel's CPU
// lists.
func sharedCPUChecks(shared, online, isolated, nohz cpuset.Set) []Check {
	var out []Check
	if missing := shared.Difference(online); !missing.IsEmpty() {
		out = append(out, failCheck("shared-online", fmt.Sprintf("offline shared CPUs: %s", missing),
			"every shared CPU online", "bring the CPUs online, or change sharedCpus in the plugin config"))
	} else {
		out = append(out, passCheck("shared-online", fmt.Sprintf("shared %s online (online: %s)", shared, online), "every shared CPU online"))
	}
	if both := shared.Intersection(isolated); !both.IsEmpty() {
		out = append(out, failCheck("shared-isolcpus", fmt.Sprintf("isolcpus shared CPUs: %s", both),
			"no shared CPU in isolcpus", "remove the shared CPUs from isolcpus on the kernel command line (isolate the exclusive CPUs only)"))
	} else {
		out = append(out, passCheck("shared-isolcpus", fmt.Sprintf("isolcpus: %s", orNone(isolated)), "no shared CPU in isolcpus"))
	}
	if both := shared.Intersection(nohz); !both.IsEmpty() {
		out = append(out, failCheck("shared-nohz", fmt.Sprintf("shared/nohz overlap: %s", both),
			"no shared CPU in nohz_full", "remove the shared CPUs from nohz_full on the kernel command line"))
	} else {
		out = append(out, passCheck("shared-nohz", fmt.Sprintf("nohz_full: %s", orNone(nohz)), "no shared CPU in nohz_full"))
	}
	return out
}

func orNone(s cpuset.Set) string {
	if s.IsEmpty() {
		return "none"
	}
	return s.String()
}

// exclusiveCheck is "every exclusive CPU is in the kernel isolated set". With
// no exclusive CPUs there is nothing to look at: it is skipped, not passed.
func exclusiveCheck(isolated, exclusive cpuset.Set) Check {
	const want = "every exclusive CPU in isolcpus"
	if exclusive.IsEmpty() {
		return Check{Name: "exclusive-isolated", Status: Skip, Observed: "no exclusive CPUs given", Expected: want,
			Fix: "pass the container's exclusive CPUs (explain --exclusive) to check this"}
	}
	if missing := exclusive.Difference(isolated); !missing.IsEmpty() {
		return failCheck("exclusive-isolated", fmt.Sprintf("exclusive CPU not isolated: %s", missing), want,
			"add the exclusive CPUs to isolcpus on the kernel command line, or fix the pod's CPU request")
	}
	return passCheck("exclusive-isolated", fmt.Sprintf("exclusive %s inside isolcpus %s", exclusive, isolated), want)
}

// nicAffinityCheck turns the NIC refusals into one check. Per-interrupt failures
// collapse into one row: the first is the observation, the rest are counted,
// and Detail has them all.
func nicAffinityCheck(refusals []string, summary string, allowed cpuset.Set) Check {
	want := fmt.Sprintf("every NIC interrupt, requested and effective, inside %s", allowed)
	if len(refusals) == 0 {
		return passCheck("nic-irq-affinity", fmt.Sprintf("NICs (interrupts) %s, all inside %s", summary, allowed), want)
	}
	observed := refusals[0]
	// The no-interrupt evidence is long: the log and explain have it all.
	if before, _, ok := strings.Cut(observed, ": no NIC interrupt found:"); ok {
		observed = before + ": no NIC interrupt found"
	}
	if len(refusals) > 1 {
		observed += fmt.Sprintf(" (+%d more)", len(refusals)-1)
	}
	return Check{
		Name: "nic-irq-affinity", Status: Fail, Observed: observed, Expected: want,
		Fix:    fmt.Sprintf("pin every NIC interrupt inside %s (smp_affinity_list) and keep irqbalance off it; if a NIC lists no interrupt, see the sources named in the log or in `ergon-cpus explain`", allowed),
		Detail: strings.Join(refusals, "; "),
	}
}

// ContractError is the refusal of a hot create: the failed checks, ranked.
type ContractError struct{ Checks []Check }

// Error is every failure's full detail, joined. It is for the plugin log.
func (e *ContractError) Error() string {
	parts := make([]string, 0, len(e.Checks))
	for _, c := range e.Checks {
		parts = append(parts, c.Detail)
	}
	return strings.Join(parts, "; ")
}

// maxShort bounds the pod-facing message: the kubelet and the event API cut
// long messages.
const (
	maxShort = 900
	maxPart  = 300
	// maxNames bounds the whole line when later checks are given by name only.
	maxNames = 1000
	// minExpected is how much of "expected" a cut part keeps, at least.
	minExpected = 24
)

// Short is the one-line message for the pod: every failed check in fix
// order, each with what was observed, what was expected and the fix. When a
// part is too long, what was observed and expected are cut, never the fix.
// When the parts together are too long, the last checks are given by name
// only, so no failed check is missing. The full detail stays in the plugin
// log and in `ergon-cpus explain`.
func (e *ContractError) Short() string {
	plural := "checks"
	if len(e.Checks) == 1 {
		plural = "check"
	}
	head := fmt.Sprintf("node contract failed %d %s, fix in this order: ", len(e.Checks), plural)
	const tail = "; full detail in the plugin log, or run `ergon-cpus explain` in the plugin pod"
	parts := make([]string, len(e.Checks))
	for i, c := range e.Checks {
		parts[i] = shortPart(i+1, c)
	}
	build := func(k int) string {
		body := strings.Join(parts[:k], "; ")
		return head + body + namesOnly(e.Checks, k, maxNames-len(head)-len(body)-len(tail)) + tail
	}
	k := len(parts)
	for k > 1 && len(build(k)) > maxShort {
		k--
	}
	return build(k)
}

// shortPart is one failed check for the pod line, at most maxPart long unless
// its fix alone is longer: observed and expected give way, the fix does not.
func shortPart(n int, c Check) string {
	prefix := fmt.Sprintf("%d) %s: observed ", n, c.Name)
	const mid = ", expected "
	fix := ", fix " + c.Fix
	room := maxPart - len([]rune(prefix+mid+fix))
	obs, exp := c.Observed, c.Expected
	if len([]rune(obs))+len([]rune(exp)) > room {
		// What was seen matters more than what was expected (the check name
		// and the fix say that): expected gives way first, down to a floor.
		keepObs := min(len([]rune(obs)), max(room-min(len([]rune(exp)), minExpected), room/2))
		obs = cutRunes(obs, keepObs)
		exp = cutRunes(exp, room-keepObs)
	}
	return prefix + obs + mid + exp + fix
}

func cutRunes(s string, n int) string {
	r := []rune(s)
	if len(r) <= n {
		return s
	}
	if n <= 3 {
		return "..."
	}
	return string(r[:n-3]) + "..."
}

// namesOnly lists the checks from index k on by number and name, as many as
// fit in room bytes, then how many more there are.
func namesOnly(checks []Check, k, room int) string {
	if k >= len(checks) {
		return ""
	}
	const lead = "; also failing: "
	var b strings.Builder
	b.WriteString(lead)
	room -= len(lead)
	for i := k; i < len(checks); i++ {
		item := fmt.Sprintf("%d) %s", i+1, checks[i].Name)
		if i > k {
			item = ", " + item
		}
		if i > k && len(item) > room {
			fmt.Fprintf(&b, ", +%d more", len(checks)-i)
			break
		}
		b.WriteString(item)
		room -= len(item)
	}
	return b.String()
}

// nicEvidence names every source the NIC discovery read for one network
// interface, and what each returned: the device path and driver, the
// interrupts its PCI function lists (msi_irqs), a legacy interrupt line
// (device/irq), VMBus channels, and the /proc/interrupts lines that name the
// interface or its driver. The last one is information only: nothing decides
// on it.
func nicEvidence(sysRoot, procRoot, name string) string {
	dev := filepath.Join(sysRoot, "class/net", name, "device")
	path, err := filepath.EvalSymlinks(dev)
	if err != nil {
		path = dev
	}
	driver := "unknown"
	if target, err := os.Readlink(filepath.Join(dev, "driver")); err == nil {
		driver = filepath.Base(target)
	}
	// A virtio-style device is a child of its PCI function
	// (.../0000:00:03.0/virtio0): the vectors sit on the parent, and
	// /proc/interrupts names the child ("virtio0-input.0"). Both are shown;
	// neither is read by the discovery.
	var parent string
	var extra []string
	if base := filepath.Base(path); !strings.Contains(base, ":") && path != dev {
		pdir := filepath.Dir(path)
		parent = fmt.Sprintf("; parent %s msi_irqs: %s", filepath.Base(pdir), evidenceMSI(pdir))
		extra = append(extra, base)
	}
	return fmt.Sprintf("device %s (driver %s); msi_irqs: %s; device/irq: %s; vmbus channels: %s%s; %s",
		path, driver, evidenceMSI(dev), evidenceLegacyIRQ(dev), evidenceVMBus(dev), parent, evidenceProcInterrupts(procRoot, name, driver, extra...))
}

func evidenceMSI(dev string) string {
	entries, err := os.ReadDir(filepath.Join(dev, "msi_irqs"))
	if errors.Is(err, fs.ErrNotExist) {
		return "missing"
	}
	if err != nil {
		return "unreadable: " + err.Error()
	}
	n := 0
	for _, e := range entries {
		if _, conv := strconv.Atoi(e.Name()); conv == nil {
			n++
		}
	}
	if n == 0 {
		return "empty"
	}
	return fmt.Sprintf("%d interrupt(s)", n)
}

func evidenceLegacyIRQ(dev string) string {
	data, err := os.ReadFile(filepath.Join(dev, "irq"))
	if errors.Is(err, fs.ErrNotExist) {
		return "missing"
	}
	if err != nil {
		return "unreadable: " + err.Error()
	}
	text := strings.TrimSpace(string(data))
	n, conv := strconv.Atoi(text)
	if conv != nil {
		return fmt.Sprintf("unparsable %q", text)
	}
	if n <= 0 {
		return fmt.Sprintf("%d (no legacy interrupt)", n)
	}
	// Discovery reads the legacy line only when there is no msi_irqs
	// directory at all, even an empty one.
	if _, err := os.Stat(filepath.Join(dev, "msi_irqs")); err == nil {
		return fmt.Sprintf("%d (not used: msi_irqs exists)", n)
	}
	return fmt.Sprintf("%d", n)
}

func evidenceVMBus(dev string) string {
	entries, err := os.ReadDir(filepath.Join(dev, "channels"))
	if errors.Is(err, fs.ErrNotExist) {
		return "missing"
	}
	if err != nil {
		return "unreadable: " + err.Error()
	}
	if len(entries) == 0 {
		return "empty"
	}
	return fmt.Sprintf("%d channel(s)", len(entries))
}

func evidenceProcInterrupts(procRoot, name, driver string, extra ...string) string {
	data, err := os.ReadFile(filepath.Join(procRoot, "interrupts"))
	if errors.Is(err, fs.ErrNotExist) {
		return "/proc/interrupts: missing"
	}
	if err != nil {
		return "/proc/interrupts: unreadable: " + err.Error()
	}
	needles := []string{name}
	label := fmt.Sprintf("%q", name)
	if driver != "unknown" {
		needles = append(needles, driver)
		label += fmt.Sprintf(" or %q", driver)
	}
	for _, x := range extra {
		needles = append(needles, x)
		label += fmt.Sprintf(" or %q", x)
	}
	var hits []string
	for _, line := range strings.Split(string(data), "\n") {
		for _, n := range needles {
			if strings.Contains(line, n) {
				hits = append(hits, strings.TrimSpace(line))
				break
			}
		}
	}
	out := fmt.Sprintf("/proc/interrupts: %d line(s) name %s (not used for the decision)", len(hits), label)
	if len(hits) > 0 {
		first := hits[0]
		if r := []rune(first); len(r) > 100 {
			first = string(r[:100]) + "..."
		}
		out += fmt.Sprintf(", first: %q", first)
	}
	return out
}
