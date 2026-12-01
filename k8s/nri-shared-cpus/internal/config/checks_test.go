// SPDX-License-Identifier: Apache-2.0

package config

import (
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/mimran1980/ergon/k8s/nri-shared-cpus/internal/cpuset"
)

// brokenKubelet is a kubelet config with the policy off and the quota off.
func brokenKubelet() string {
	body := strings.Replace(staticKubelet("0-2", "true"), "cpuManagerPolicy: static", "cpuManagerPolicy: none", 1)
	return strings.Replace(body, "cpuCFSQuota: true", "cpuCFSQuota: false", 1)
}

var wantCheckOrder = []string{
	"kubelet-config",
	"cpu-manager-policy",
	"cpu-cfs-quota",
	"exclusive-cpu-quota-gate",
	"reserved-set",
	"smt-whole-cores",
	"smt-full-pcpus-only",
	"kubelet-configz",
	"kubelet-overrides",
	"shared-online",
	"shared-isolcpus",
	"shared-nohz",
	"nic-irq-affinity",
}

func checkNames(cs []Check) []string {
	var out []string
	for _, c := range cs {
		out = append(out, c.Name)
	}
	return out
}

func checkByName(t *testing.T, cs []Check, name string) Check {
	t.Helper()
	for _, c := range cs {
		if c.Name == name {
			return c
		}
	}
	t.Fatalf("no check %q in %v", name, checkNames(cs))
	return Check{}
}

func TestEvaluateReturnsEveryCheckRankedWithValues(t *testing.T) {
	fx := tradingFixture(t)
	rep, err := Evaluate(fx.src, mustShared(t, "0-1"))
	if err != nil {
		t.Fatal(err)
	}
	if got := strings.Join(checkNames(rep.Checks), ","); got != strings.Join(wantCheckOrder, ",") {
		t.Fatalf("checks = %s\nwant     %s", got, strings.Join(wantCheckOrder, ","))
	}
	for _, c := range rep.Checks {
		// The trading fixture has no SMT, so its SMT rows are skipped, never passed.
		want := Pass
		if strings.HasPrefix(c.Name, "smt-") {
			want = Skip
		}
		if c.Status != want || c.Observed == "" || c.Expected == "" {
			t.Errorf("%s: status %d observed %q expected %q: a pass still shows what was seen", c.Name, c.Status, c.Observed, c.Expected)
		}
	}
}

func TestFailedChecksCarryObservedExpectedAndFixInFixOrder(t *testing.T) {
	fx := tradingFixture(t)
	// Two faults: the policy is not static (rank 2) and the quota is off (rank 3).
	body := brokenKubelet()
	if err := os.WriteFile(fx.src.KubeletConfig, []byte(body), 0o644); err != nil {
		t.Fatal(err)
	}
	fx.src.ConfigZ, fx.src.Overrides = "", ""
	rep, err := Evaluate(fx.src, mustShared(t, "0-1"))
	if err != nil {
		t.Fatal(err)
	}
	var failed []string
	for _, c := range rep.Checks {
		if c.Status != Fail {
			continue
		}
		failed = append(failed, c.Name)
		if c.Observed == "" || c.Expected == "" || c.Fix == "" || c.Detail == "" {
			t.Errorf("%s: observed %q expected %q fix %q detail %q: all four are needed", c.Name, c.Observed, c.Expected, c.Fix, c.Detail)
		}
	}
	if got := strings.Join(failed, ","); got != "cpu-manager-policy,cpu-cfs-quota" {
		t.Fatalf("failed = %s, want cpu-manager-policy,cpu-cfs-quota in fix order", got)
	}
	// The refusal text that logs and older callers read is unchanged.
	for _, want := range []string{"cpuManagerPolicy is \"none\"", "cpuCFSQuota disabled"} {
		if rep.Err() == nil || !strings.Contains(rep.Err().Error(), want) {
			t.Errorf("Err() = %v, want %q", rep.Err(), want)
		}
	}
}

func TestShortMessageIsOneLineAndRanked(t *testing.T) {
	fx := tradingFixture(t)
	body := brokenKubelet()
	if err := os.WriteFile(fx.src.KubeletConfig, []byte(body), 0o644); err != nil {
		t.Fatal(err)
	}
	fx.src.ConfigZ, fx.src.Overrides = "", ""
	err := CheckContract(fx.src, mustShared(t, "0-1"), mustShared(t, "3,4"))
	var ce *ContractError
	if !errors.As(err, &ce) {
		t.Fatalf("err = %v, want a *ContractError", err)
	}
	short := ce.Short()
	if strings.Contains(short, "\n") {
		t.Fatalf("short message has a newline: %q", short)
	}
	for _, want := range []string{"failed 2 checks", "1) cpu-manager-policy", "2) cpu-cfs-quota", "observed", "expected", "fix"} {
		if !strings.Contains(short, want) {
			t.Errorf("short message %q lacks %q", short, want)
		}
	}
	if strings.Index(short, "cpu-manager-policy") > strings.Index(short, "cpu-cfs-quota") {
		t.Errorf("short message %q is not in fix order", short)
	}
	// The error text, the one the log gets, still has the whole detail.
	if !strings.Contains(ce.Error(), "cpuCFSQuota disabled") || !strings.Contains(ce.Error(), "cpuManagerPolicy is") {
		t.Errorf("Error() = %q lost the detail", ce.Error())
	}
}

func TestShortMessageIsCapped(t *testing.T) {
	var cs []Check
	for i := 0; i < 30; i++ {
		cs = append(cs, Check{Name: "c" + strings.Repeat("x", 40), Status: Fail,
			Observed: strings.Repeat("o", 80), Expected: strings.Repeat("e", 80), Fix: strings.Repeat("f", 80), Detail: "d"})
	}
	short := (&ContractError{Checks: cs}).Short()
	if len(short) > 1100 || !strings.Contains(short, "more") || strings.Contains(short, "\n") {
		t.Fatalf("short = %d bytes: %q", len(short), short)
	}
}

func TestExclusiveCheckIsSkippedWithoutExclusiveCPUs(t *testing.T) {
	fx := tradingFixture(t)
	cs, err := RunContract(fx.src, mustShared(t, "0-1"), cpuset.Set{})
	if err != nil {
		t.Fatal(err)
	}
	if c := checkByName(t, cs, "exclusive-isolated"); c.Status != Skip {
		t.Fatalf("exclusive-isolated status = %d, want Skip: it never passes with nothing to look at", c.Status)
	}
	cs, err = RunContract(fx.src, mustShared(t, "0-1"), mustShared(t, "3,4"))
	if err != nil {
		t.Fatal(err)
	}
	if c := checkByName(t, cs, "exclusive-isolated"); c.Status != Pass {
		t.Fatalf("exclusive-isolated status = %d, want Pass", c.Status)
	}
	cs, err = RunContract(fx.src, mustShared(t, "0-1"), mustShared(t, "2,3"))
	if err != nil {
		t.Fatal(err)
	}
	c := checkByName(t, cs, "exclusive-isolated")
	if c.Status != Fail || !strings.Contains(c.Observed, "exclusive CPU not isolated") || c.Fix == "" {
		t.Fatalf("exclusive-isolated = %+v", c)
	}
}

// A kubelet config that cannot be read hides every check that needs it: the
// one failure is the one to fix.
func TestMissingKubeletConfigIsTheOnlyFailureToFixFirst(t *testing.T) {
	fx := writeFixture(t, "0-47\n", "3-47\n", "3-47\n", "", "", "", []fixNIC{{name: "eth0", irqs: []fixIRQ{{n: 40, requested: "2\n", effective: "2\n"}}}}, nil)
	cs, err := RunContract(fx.src, mustShared(t, "0-1"), cpuset.Set{})
	if err != nil {
		t.Fatal(err)
	}
	if cs[0].Name != "kubelet-config" || cs[0].Status != Fail || !strings.Contains(cs[0].Observed, "not mounted") {
		t.Fatalf("first check = %+v", cs[0])
	}
	for _, c := range cs[1:] {
		if c.Name == "cpu-manager-policy" || c.Name == "nic-irq-affinity" {
			t.Errorf("%s ran without a kubelet config", c.Name)
		}
	}
}

// NIC discovery evidence: one test per source the code reads.

func nicEvidenceFixture(t *testing.T) fixture {
	t.Helper()
	return writeFixture(t, "0-47\n", "3-47\n", "3-47\n", staticKubelet("0-2", "true"), "", "", nil, nil)
}

func nicDevice(t *testing.T, fx fixture, name, driver string) string {
	t.Helper()
	real := filepath.Join(fx.root, "sys/devices/pci0000:00/0000:00:1f.0")
	if err := os.MkdirAll(real, 0o755); err != nil {
		t.Fatal(err)
	}
	if driver != "" {
		drv := filepath.Join(fx.root, "sys/bus/pci/drivers", driver)
		if err := os.MkdirAll(drv, 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.Symlink(drv, filepath.Join(real, "driver")); err != nil {
			t.Fatal(err)
		}
	}
	netDir := filepath.Join(fx.src.SysRoot, "class/net", name)
	if err := os.MkdirAll(netDir, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(real, filepath.Join(netDir, "device")); err != nil {
		t.Fatal(err)
	}
	// The check reports the resolved path (a temp dir can sit behind a link).
	resolved, err := filepath.EvalSymlinks(real)
	if err != nil {
		t.Fatal(err)
	}
	return resolved
}

func nicCheck(t *testing.T, fx fixture) Check {
	t.Helper()
	rep, err := Evaluate(fx.src, mustShared(t, "0-1"))
	if err != nil {
		t.Fatal(err)
	}
	return checkByName(t, rep.Checks, "nic-irq-affinity")
}

func TestNICNoInterruptNamesDevicePathAndDriver(t *testing.T) {
	fx := nicEvidenceFixture(t)
	real := nicDevice(t, fx, "dev73", "ena")
	c := nicCheck(t, fx)
	if c.Status != Fail {
		t.Fatalf("status = %d", c.Status)
	}
	for _, want := range []string{"NIC dev73: no NIC interrupt found", real, "driver ena"} {
		if !strings.Contains(c.Detail, want) {
			t.Errorf("detail %q lacks %q", c.Detail, want)
		}
	}
}

func TestNICNoInterruptReportsMSIIRQSource(t *testing.T) {
	fx := nicEvidenceFixture(t)
	real := nicDevice(t, fx, "dev73", "ena")
	if c := nicCheck(t, fx); !strings.Contains(c.Detail, "msi_irqs: missing") {
		t.Errorf("no msi_irqs directory: %q", c.Detail)
	}
	if err := os.MkdirAll(filepath.Join(real, "msi_irqs"), 0o755); err != nil {
		t.Fatal(err)
	}
	if c := nicCheck(t, fx); !strings.Contains(c.Detail, "msi_irqs: empty") {
		t.Errorf("empty msi_irqs directory: %q", c.Detail)
	}
}

func TestNICNoInterruptReportsLegacyIRQSource(t *testing.T) {
	fx := nicEvidenceFixture(t)
	real := nicDevice(t, fx, "dev73", "ena")
	if c := nicCheck(t, fx); !strings.Contains(c.Detail, "device/irq: missing") {
		t.Errorf("no irq file: %q", c.Detail)
	}
	if err := os.WriteFile(filepath.Join(real, "irq"), []byte("0\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if c := nicCheck(t, fx); !strings.Contains(c.Detail, "device/irq: 0 (no legacy interrupt)") {
		t.Errorf("irq 0: %q", c.Detail)
	}
}

func TestNICNoInterruptReportsVMBusSource(t *testing.T) {
	fx := nicEvidenceFixture(t)
	real := nicDevice(t, fx, "dev73", "hv_netvsc")
	if c := nicCheck(t, fx); !strings.Contains(c.Detail, "vmbus channels: missing") {
		t.Errorf("no channels directory: %q", c.Detail)
	}
	if err := os.MkdirAll(filepath.Join(real, "channels"), 0o755); err != nil {
		t.Fatal(err)
	}
	if c := nicCheck(t, fx); !strings.Contains(c.Detail, "vmbus channels: empty") {
		t.Errorf("empty channels directory: %q", c.Detail)
	}
}

// /proc/interrupts is reported and never used to decide: the matching rules
// are unchanged.
func TestNICNoInterruptReportsProcInterruptsAsInformation(t *testing.T) {
	fx := nicEvidenceFixture(t)
	nicDevice(t, fx, "dev73", "ena")
	if c := nicCheck(t, fx); !strings.Contains(c.Detail, "/proc/interrupts: missing") {
		t.Errorf("no /proc/interrupts: %q", c.Detail)
	}
	lines := "           CPU0       CPU1\n 41:   10   0  PCI-MSIX-0000:00:1f.0   0-edge  ena-mgmnt@pci:0000:00:1f.0\n 42:   5   0  PCI-MSIX   1-edge  ena-Tx-Rx-0\n  1:   1   0  IO-APIC  timer\n"
	if err := os.MkdirAll(fx.src.ProcRoot, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(fx.src.ProcRoot, "interrupts"), []byte(lines), 0o644); err != nil {
		t.Fatal(err)
	}
	c := nicCheck(t, fx)
	for _, want := range []string{"/proc/interrupts: 2 line(s) name \"dev73\" or \"ena\"", "not used for the decision", "ena-mgmnt"} {
		if !strings.Contains(c.Detail, want) {
			t.Errorf("detail %q lacks %q", c.Detail, want)
		}
	}
	if c.Status != Fail {
		t.Fatal("/proc/interrupts lines turned a failure into a pass: the matching rule changed")
	}
}

func TestNICNoInterruptUnknownDriver(t *testing.T) {
	fx := nicEvidenceFixture(t)
	nicDevice(t, fx, "dev73", "")
	if c := nicCheck(t, fx); !strings.Contains(c.Detail, "driver unknown") {
		t.Errorf("no driver link: %q", c.Detail)
	}
}

// An empty msi_irqs directory ends the search: discovery never reads the
// legacy line then. The evidence must not print that line as if it counted.
func TestNICEvidenceSaysTheLegacyLineIsIgnoredBesideAnEmptyMSIDir(t *testing.T) {
	fx := nicEvidenceFixture(t)
	real := nicDevice(t, fx, "dev73", "ena")
	if err := os.MkdirAll(filepath.Join(real, "msi_irqs"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(real, "irq"), []byte("19\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	c := nicCheck(t, fx)
	if c.Status != Fail {
		t.Fatal("the legacy line turned a failure into a pass: the matching rule changed")
	}
	if !strings.Contains(c.Detail, "device/irq: 19 (not used: msi_irqs exists)") {
		t.Errorf("detail %q does not say the legacy line was not used", c.Detail)
	}
	// Without an msi_irqs directory the legacy line is what discovery uses.
	fx2 := nicEvidenceFixture(t)
	real2 := nicDevice(t, fx2, "dev73", "ena")
	if err := os.WriteFile(filepath.Join(real2, "irq"), []byte("19\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if c := nicCheck(t, fx2); strings.Contains(c.Detail, "not used") {
		t.Errorf("the legacy line is used here, but the detail says otherwise: %q", c.Detail)
	}
}

// virtio-style NICs hang under their PCI function (.../0000:00:03.0/virtio0):
// the vectors sit on the parent and /proc/interrupts names "virtio0-input.0".
// Both are reported as information; the matching rule stays unchanged.
func TestNICEvidenceNamesTheParentFunctionAndDeviceForVirtio(t *testing.T) {
	fx := nicEvidenceFixture(t)
	parent := filepath.Join(fx.root, "sys/devices/pci0000:00/0000:00:03.0")
	real := filepath.Join(parent, "virtio0")
	if err := os.MkdirAll(filepath.Join(parent, "msi_irqs"), 0o755); err != nil {
		t.Fatal(err)
	}
	for _, n := range []string{"24", "25"} {
		if err := os.WriteFile(filepath.Join(parent, "msi_irqs", n), []byte("msix\n"), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	if err := os.MkdirAll(real, 0o755); err != nil {
		t.Fatal(err)
	}
	netDir := filepath.Join(fx.src.SysRoot, "class/net", "eth0")
	if err := os.MkdirAll(netDir, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(real, filepath.Join(netDir, "device")); err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(fx.src.ProcRoot, 0o755); err != nil {
		t.Fatal(err)
	}
	lines := " 24:  1  0  PCI-MSIX-0000:00:03.0  0-edge  virtio0-config\n 25:  4  0  PCI-MSIX-0000:00:03.0  1-edge  virtio0-input.0\n"
	if err := os.WriteFile(filepath.Join(fx.src.ProcRoot, "interrupts"), []byte(lines), 0o644); err != nil {
		t.Fatal(err)
	}
	c := nicCheck(t, fx)
	if c.Status != Fail {
		t.Fatal("the parent's interrupts turned a failure into a pass: the matching rule changed")
	}
	for _, want := range []string{"parent 0000:00:03.0 msi_irqs: 2 interrupt(s)", `"virtio0"`, "2 line(s)", "virtio0-config"} {
		if !strings.Contains(c.Detail, want) {
			t.Errorf("detail %q lacks %q", c.Detail, want)
		}
	}
}
