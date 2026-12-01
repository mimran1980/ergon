// SPDX-License-Identifier: Apache-2.0

package config

import (
	"bytes"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func explainArgs(fx fixture, extra ...string) []string {
	args := []string{"--host-sys", fx.src.SysRoot, "--host-proc", fx.src.ProcRoot, "--kubelet-config", fx.src.KubeletConfig}
	if fx.src.ConfigZ != "" {
		args = append(args, "--kubelet-configz", fx.src.ConfigZ)
	}
	if fx.src.Overrides != "" {
		args = append(args, "--kubelet-overrides", fx.src.Overrides)
	}
	return append(args, extra...)
}

func runExplain(t *testing.T, args []string) (code int, out, errOut string) {
	t.Helper()
	var o, e bytes.Buffer
	code = RunExplain(args, &o, &e)
	return code, o.String(), e.String()
}

func TestExplainPassesOnAGoodNode(t *testing.T) {
	fx := tradingFixture(t)
	code, out, errOut := runExplain(t, explainArgs(fx, "--shared", "0-1", "--exclusive", "3,4"))
	if code != 0 {
		t.Fatalf("exit %d\n%s\n%s", code, out, errOut)
	}
	for _, want := range []string{"PASS kubelet-config", "PASS cpu-manager-policy", "PASS nic-irq-affinity", "PASS exclusive-isolated", "0 of 14 checks failed"} {
		if !strings.Contains(out, want) {
			t.Errorf("output lacks %q:\n%s", want, out)
		}
	}
	if strings.Contains(out, "FAIL") {
		t.Errorf("a failure on a good node:\n%s", out)
	}
	if !strings.Contains(out, "observed:") || !strings.Contains(out, "expected:") {
		t.Errorf("a pass shows no observed or expected value:\n%s", out)
	}
}

func TestExplainSkipsTheExclusiveCheckWithoutExclusiveCPUs(t *testing.T) {
	fx := tradingFixture(t)
	code, out, _ := runExplain(t, explainArgs(fx, "--shared", "0-1"))
	if code != 0 || !strings.Contains(out, "SKIP exclusive-isolated") || strings.Contains(out, "PASS exclusive-isolated") {
		t.Fatalf("exit %d, the exclusive check must be SKIP, never PASS:\n%s", code, out)
	}
}

func TestExplainFailsWithFixAndExitsOne(t *testing.T) {
	fx := tradingFixture(t)
	if err := os.WriteFile(fx.src.KubeletConfig, []byte(brokenKubelet()), 0o644); err != nil {
		t.Fatal(err)
	}
	fx.src.ConfigZ, fx.src.Overrides = "", ""
	code, out, _ := runExplain(t, explainArgs(fx, "--shared", "0-1"))
	if code != 1 {
		t.Fatalf("exit %d, want 1\n%s", code, out)
	}
	for _, want := range []string{"FAIL cpu-manager-policy", "FAIL cpu-cfs-quota", "fix:", "2 of 12 checks failed"} {
		if !strings.Contains(out, want) {
			t.Errorf("output lacks %q:\n%s", want, out)
		}
	}
	if strings.Index(out, "cpu-manager-policy") > strings.Index(out, "cpu-cfs-quota") {
		t.Errorf("failures are not in fix order:\n%s", out)
	}
}

// explain is the plugin's check code: the same names fail for the same node.
func TestExplainFailsTheSameChecksTheHotCreateRefuses(t *testing.T) {
	fx := tradingFixture(t)
	if err := os.WriteFile(fx.src.KubeletConfig, []byte(brokenKubelet()), 0o644); err != nil {
		t.Fatal(err)
	}
	shared := mustShared(t, "0-1")
	checks, err := RunContract(fx.src, shared, mustShared(t, "3,4"))
	if err != nil {
		t.Fatal(err)
	}
	_, out, _ := runExplain(t, explainArgs(fx, "--shared", "0-1", "--exclusive", "3,4"))
	for _, c := range checks {
		if got := strings.Contains(out, c.Status.String()+" "+c.Name); !got {
			t.Errorf("explain does not show %s %s:\n%s", c.Status, c.Name, out)
		}
	}
}

func TestExplainShowsTheNICEvidenceOnAFailure(t *testing.T) {
	fx := nicEvidenceFixture(t)
	nicDevice(t, fx, "dev73", "ena")
	code, out, _ := runExplain(t, explainArgs(fx, "--shared", "0-1"))
	if code != 1 {
		t.Fatalf("exit %d", code)
	}
	for _, want := range []string{"dev73", "driver ena", "msi_irqs: missing", "device/irq: missing", "vmbus channels: missing", "/proc/interrupts: missing"} {
		if !strings.Contains(out, want) {
			t.Errorf("explain output lacks %q:\n%s", want, out)
		}
	}
}

func TestExplainReadsTheSharedListFromTheConfigFile(t *testing.T) {
	fx := tradingFixture(t)
	cfg := filepath.Join(t.TempDir(), "config.yaml")
	if err := os.WriteFile(cfg, []byte("sharedCpus: \"0-1\"\nnamespaces: [trading]\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	code, out, errOut := runExplain(t, explainArgs(fx, "--config", cfg))
	if code != 0 || !strings.Contains(out, "shared 0-1") {
		t.Fatalf("exit %d\n%s\n%s", code, out, errOut)
	}
}

func TestExplainUsageErrorsExitTwo(t *testing.T) {
	fx := tradingFixture(t)
	for name, args := range map[string][]string{
		"no shared list":    explainArgs(fx),
		"unknown flag":      explainArgs(fx, "--shared", "0-1", "--nope"),
		"bad shared list":   explainArgs(fx, "--shared", "x"),
		"bad exclusive":     explainArgs(fx, "--shared", "0-1", "--exclusive", "x"),
		"shared and config": explainArgs(fx, "--shared", "0-1", "--config", "/nonexistent"),
	} {
		if code, _, errOut := runExplain(t, args); code != 2 || errOut == "" {
			t.Errorf("%s: exit %d, stderr %q, want 2 and a message", name, code, errOut)
		}
	}
}

// An interface whose name is not a familiar one (dev73) is reported as the
// kernel names it, with the evidence lines, in the NIC check's section.
func TestExplainNamesAnUnknownNICAsGiven(t *testing.T) {
	fx := nicEvidenceFixture(t)
	nicDevice(t, fx, "dev73", "ena")
	code, out, _ := runExplain(t, explainArgs(fx, "--shared", "0-1"))
	if code != 1 {
		t.Fatalf("exit %d, want 1:\n%s", code, out)
	}
	i := strings.Index(out, "FAIL nic-irq-affinity")
	if i < 0 {
		t.Fatalf("no FAIL nic-irq-affinity:\n%s", out)
	}
	section := out[i:]
	if j := strings.Index(section[1:], "\nPASS"); j >= 0 {
		section = section[:j+1]
	}
	for _, want := range []string{"NIC dev73: no NIC interrupt found", "driver ena", "msi_irqs: missing"} {
		if !strings.Contains(section, want) {
			t.Errorf("the NIC section lacks %q:\n%s", want, section)
		}
	}
}
