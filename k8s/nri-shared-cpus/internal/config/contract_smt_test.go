// SPDX-License-Identifier: Apache-2.0

package config

import (
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/mimran1980/ergon/k8s/nri-shared-cpus/internal/cpuset"
)

// The SMT fixtures are a synthetic 16-CPU, 8-core node laid out like an x86
// cloud instance: CPU n and n+8 are the two threads of one core.

const (
	smtPolicyOpts  = "cpuManagerPolicyOptions:\n  full-pcpus-only: \"true\"\n"
	smtBaseKubelet = "apiVersion: kubelet.config.k8s.io/v1beta1\nkind: KubeletConfiguration\ncpuManagerPolicy: static\n"
)

// smtKubelet is a static-policy kubelet file with the given reservedSystemCPUs
// and extra lines (the policy options).
func smtKubelet(reserved, extra string) string {
	return smtBaseKubelet + extra + "reservedSystemCPUs: \"" + reserved + "\"\n"
}

// smtFixture is the 16-CPU node: reserved 0-3,8-11 (whole cores 0-3), NIC
// interrupts on the reserved CPUs, and thread_siblings_list written for every
// CPU as n / n+8. kubelet is the kubelet file body.
func smtFixture(t *testing.T, kubelet string) fixture {
	t.Helper()
	nic := fixIRQ{n: 40, requested: "2-3,10-11\n", effective: "2-3,10-11\n"}
	fx := writeFixture(t, "0-15\n", "4-7,12-15\n", "4-7,12-15\n", kubelet, "", "",
		[]fixNIC{{name: "eth0", irqs: []fixIRQ{nic}}}, nil)
	writeSiblingFiles(t, fx.src.SysRoot, 16, 8)
	return fx
}

// writeSiblingFiles writes thread_siblings_list for CPUs 0..n-1: CPU c pairs
// with c+stride below stride and c-stride at or above it; stride 0 writes one
// thread per core.
func writeSiblingFiles(t *testing.T, sysRoot string, n, stride int) {
	t.Helper()
	for c := 0; c < n; c++ {
		text := fmt.Sprintf("%d\n", c)
		if stride > 0 {
			lo := c % stride
			text = fmt.Sprintf("%d,%d\n", lo, lo+stride)
		}
		dir := filepath.Join(sysRoot, "devices/system/cpu", fmt.Sprintf("cpu%d", c), "topology")
		if err := os.MkdirAll(dir, 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(dir, "thread_siblings_list"), []byte(text), 0o644); err != nil {
			t.Fatal(err)
		}
	}
}

func checkNamed(t *testing.T, checks []Check, name string) Check {
	t.Helper()
	for _, c := range checks {
		if c.Name == name {
			return c
		}
	}
	t.Fatalf("no check %q in the contract list", name)
	return Check{}
}

func contractChecks(t *testing.T, fx fixture, shared string) []Check {
	t.Helper()
	checks, err := RunContract(fx.src, mustShared(t, shared), cpuset.Set{})
	if err != nil {
		t.Fatal(err)
	}
	return checks
}

func TestSMTWholeCoresPass(t *testing.T) {
	fx := smtFixture(t, smtKubelet("0-3,8-11", smtPolicyOpts))
	checks := contractChecks(t, fx, "0-1,8-9")
	for _, name := range []string{"smt-whole-cores", "smt-full-pcpus-only"} {
		if c := checkNamed(t, checks, name); c.Status != Pass {
			t.Errorf("%s = %s (%s), want PASS", name, c.Status, c.Observed)
		}
	}
	if err := CheckContract(fx.src, mustShared(t, "0-1,8-9"), cpuset.Set{}); err != nil {
		t.Fatalf("a whole-core SMT node must pass the contract: %v", err)
	}
}

func TestSMTSplitSharedCoreFails(t *testing.T) {
	fx := smtFixture(t, smtKubelet("0-3,8-11", smtPolicyOpts))
	// Shared 0-1 keeps CPU 8 and 9, the threads of the same two cores, outside it.
	c := checkNamed(t, contractChecks(t, fx, "0-1"), "smt-whole-cores")
	if c.Status != Fail {
		t.Fatalf("smt-whole-cores = %s, want FAIL for shared 0-1", c.Status)
	}
	// The split cores are in the detail (plugin log, explain), not in the pod line.
	for _, want := range []string{"shared", "0-1", "0,8", "sharedCpus", "0-1,8-9"} {
		if !strings.Contains(c.Detail+" "+c.Expected+" "+c.Fix, want) {
			t.Errorf("message lacks %q:\nobserved: %s\nexpected: %s\nfix: %s", want, c.Observed, c.Expected, c.Fix)
		}
	}
	err := CheckContract(fx.src, mustShared(t, "0-1"), cpuset.Set{})
	var ce *ContractError
	if !asContractError(err, &ce) || !strings.Contains(ce.Short(), "smt-whole-cores") {
		t.Fatalf("the hot refusal must name smt-whole-cores: %v", err)
	}
}

func TestSMTReservedNotWholeCoresFails(t *testing.T) {
	// Reserved 0-3 leaves threads 8-11 of the same cores out.
	fx := smtFixture(t, smtKubelet("0-3", smtPolicyOpts))
	c := checkNamed(t, contractChecks(t, fx, "0-1"), "smt-whole-cores")
	if c.Status != Fail {
		t.Fatalf("smt-whole-cores = %s, want FAIL for reservedSystemCPUs 0-3", c.Status)
	}
	for _, want := range []string{"reservedSystemCPUs", "0-3", "0-3,8-11"} {
		if !strings.Contains(c.Observed+" "+c.Expected+" "+c.Fix, want) {
			t.Errorf("message lacks %q:\nobserved: %s\nexpected: %s\nfix: %s", want, c.Observed, c.Expected, c.Fix)
		}
	}
}

func TestSMTFullPCPUsOnlyMissingFails(t *testing.T) {
	fx := smtFixture(t, smtKubelet("0-3,8-11", ""))
	c := checkNamed(t, contractChecks(t, fx, "0-1,8-9"), "smt-full-pcpus-only")
	if c.Status != Fail {
		t.Fatalf("smt-full-pcpus-only = %s, want FAIL without the option", c.Status)
	}
	for _, want := range []string{"full-pcpus-only", "cpuManagerPolicyOptions", "kubelet", "pod"} {
		if !strings.Contains(c.Observed+" "+c.Expected+" "+c.Fix, want) {
			t.Errorf("message lacks %q:\nobserved: %s\nexpected: %s\nfix: %s", want, c.Observed, c.Expected, c.Fix)
		}
	}
	err := CheckContract(fx.src, mustShared(t, "0-1,8-9"), cpuset.Set{})
	var ce *ContractError
	if !asContractError(err, &ce) || !strings.Contains(ce.Short(), "smt-full-pcpus-only") || !strings.Contains(ce.Short(), "pod spec") {
		t.Fatalf("the hot refusal must name smt-full-pcpus-only: %v", err)
	}
}

func TestSMTFullPCPUsOnlyFalseOrNonStaticFails(t *testing.T) {
	for name, body := range map[string]string{
		"option false": smtKubelet("0-3,8-11", "cpuManagerPolicyOptions:\n  full-pcpus-only: \"false\"\n"),
		"other option": smtKubelet("0-3,8-11", "cpuManagerPolicyOptions:\n  distribute-cpus-across-numa: \"true\"\n"),
		"policy none": "apiVersion: kubelet.config.k8s.io/v1beta1\nkind: KubeletConfiguration\n" + smtPolicyOpts +
			"reservedSystemCPUs: \"0-3,8-11\"\n",
	} {
		t.Run(name, func(t *testing.T) {
			fx := smtFixture(t, body)
			if c := checkNamed(t, contractChecks(t, fx, "0-1,8-9"), "smt-full-pcpus-only"); c.Status != Fail {
				t.Fatalf("smt-full-pcpus-only = %s (%s), want FAIL", c.Status, c.Observed)
			}
		})
	}
}

// TestSMTDropInSuppliesFullPCPUsOnly: EKS AL2023 puts the CPU manager settings
// in a nodeadm drop-in; the option there counts, as the kubelet merges it.
func TestSMTDropInSuppliesFullPCPUsOnly(t *testing.T) {
	fx := smtFixture(t, eksBase)
	dir := filepath.Join(fx.root, "config.json.d")
	if err := os.MkdirAll(dir, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "40-nodeadm.conf"), []byte(nodeadmDropIn("0-3,8-11")), 0o644); err != nil {
		t.Fatal(err)
	}
	fx.src.KubeletConfig = filepath.Join(fx.root, "kubelet.yaml")
	if err := os.WriteFile(fx.src.KubeletConfig, []byte(eksBase), 0o644); err != nil {
		t.Fatal(err)
	}
	fx.src.KubeletConfigDir = dir
	if c := checkNamed(t, contractChecks(t, fx, "0-1,8-9"), "smt-full-pcpus-only"); c.Status != Pass {
		t.Fatalf("smt-full-pcpus-only = %s (%s), want PASS from the drop-in", c.Status, c.Observed)
	}
	// And a drop-in without the option leaves the check failing.
	bare := strings.Replace(nodeadmDropIn("0-3,8-11"), "\"cpuManagerPolicyOptions\": {\"full-pcpus-only\": \"true\"},", "", 1)
	if err := os.WriteFile(filepath.Join(dir, "40-nodeadm.conf"), []byte(bare), 0o644); err != nil {
		t.Fatal(err)
	}
	if c := checkNamed(t, contractChecks(t, fx, "0-1,8-9"), "smt-full-pcpus-only"); c.Status != Fail {
		t.Fatalf("smt-full-pcpus-only = %s, want FAIL when no file sets the option", c.Status)
	}
}

// TestNoSMTSkipsBothRows: a node with one thread per core, and a node that
// lists no siblings at all, never pass these rows.
func TestNoSMTSkipsBothRows(t *testing.T) {
	for name, stride := range map[string]int{"one thread per core": 0, "no sibling files": -1} {
		t.Run(name, func(t *testing.T) {
			fx := smtFixture(t, smtKubelet("0-3,8-11", ""))
			if stride >= 0 {
				writeSiblingFiles(t, fx.src.SysRoot, 16, stride)
			} else {
				for c := 0; c < 16; c++ {
					if err := os.RemoveAll(filepath.Join(fx.src.SysRoot, "devices/system/cpu", fmt.Sprintf("cpu%d", c), "topology")); err != nil {
						t.Fatal(err)
					}
				}
			}
			checks := contractChecks(t, fx, "0-1")
			for _, n := range []string{"smt-whole-cores", "smt-full-pcpus-only"} {
				c := checkNamed(t, checks, n)
				if c.Status != Skip {
					t.Errorf("%s = %s, want SKIP on a node without SMT", n, c.Status)
				}
				if !strings.Contains(c.Observed, "SMT") {
					t.Errorf("%s gives no reason: %q", n, c.Observed)
				}
			}
			if stride >= 0 {
				if err := CheckContract(fx.src, mustShared(t, "0-1"), cpuset.Set{}); err != nil {
					t.Fatalf("no SMT must not fail the SMT rows: %v", err)
				}
			}
		})
	}
}

// TestSMTShortMessageKeepsTheWholeFix: the pod-facing line cuts each part at
// maxPart, and the fix is its last words: both SMT rows, failing alone and with
// both sets split over several cores, must still end with the whole fix.
func TestSMTShortMessageKeepsTheWholeFix(t *testing.T) {
	cases := []struct {
		name, kubelet, shared string
		want                  []string
	}{
		{"full-pcpus-only alone", smtKubelet("0-3,8-11", ""), "0-1,8-9",
			[]string{"smt-full-pcpus-only", "pod spec: whole-core CPU counts"}},
		{"both sets split over several cores", smtKubelet("0-3", smtPolicyOpts), "0-1",
			[]string{"smt-whole-cores", "sharedCpus (plugin", "0-1,8-9", "reservedSystemCPUs (kubelet", "0-3,8-11"}},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			fx := smtFixture(t, c.kubelet)
			var ce *ContractError
			if !asContractError(CheckContract(fx.src, mustShared(t, c.shared), cpuset.Set{}), &ce) {
				t.Fatal("want a refusal")
			}
			short := ce.Short()
			for _, w := range c.want {
				if !strings.Contains(short, w) {
					t.Errorf("the pod message lacks %q (cut?):\n%s", w, short)
				}
			}
		})
	}
}

// TestExplainShowsTheSMTRows: explain prints both rows with FAIL and the fix.
func TestExplainShowsTheSMTRows(t *testing.T) {
	fx := smtFixture(t, smtKubelet("0-3", ""))
	code, out, errOut := runExplain(t, explainArgs(fx, "--shared", "0-1"))
	if code != 1 {
		t.Fatalf("exit %d, want 1\n%s\n%s", code, out, errOut)
	}
	for _, want := range []string{"FAIL smt-whole-cores", "FAIL smt-full-pcpus-only", "full-pcpus-only"} {
		if !strings.Contains(out, want) {
			t.Errorf("explain lacks %q:\n%s", want, out)
		}
	}
}

func asContractError(err error, target **ContractError) bool {
	ce, ok := err.(*ContractError)
	if ok {
		*target = ce
	}
	return ok
}

// bigSMTFixture is a 192-CPU node, CPU n and n+96 the threads of a core, one
// core per NUMA node reserved. The NIC interrupts sit on the reserved CPUs
// outside the shared ones.
func bigSMTFixture(t *testing.T, kubelet string) fixture {
	t.Helper()
	nic := fixIRQ{n: 40, requested: "1,25,49,73\n", effective: "1,25,49,73\n"}
	fx := writeFixture(t, "0-191\n", "", "", kubelet, "", "",
		[]fixNIC{{name: "eth0", irqs: []fixIRQ{nic}}}, nil)
	writeSiblingFiles(t, fx.src.SysRoot, 192, 96)
	return fx
}

// TestSMTShortMessageKeepsTheFixOnRealisticInputs: a 192-CPU node whose two
// sets are split on four cores each, and a kubelet with four other policy
// options set, must still show the whole fix in the pod message.
func TestSMTShortMessageKeepsTheFixOnRealisticInputs(t *testing.T) {
	otherOpts := "cpuManagerPolicyOptions:\n  distribute-cpus-across-numa: \"true\"\n  align-by-socket: \"true\"\n" +
		"  prefer-align-cpus-by-uncorecache: \"true\"\n  strict-cpu-reservation: \"true\"\n"
	cases := []struct {
		name  string
		build func(t *testing.T) fixture
		share string
		want  []string
	}{
		{"192 CPUs, both sets split on four cores", func(t *testing.T) fixture {
			return bigSMTFixture(t, smtKubelet("0-1,24-25,48-49,72-73", smtPolicyOpts))
		}, "0,24,48,72", []string{"sharedCpus (plugin", "0,24,48,72,96,120,144,168", "reservedSystemCPUs (kubelet", "72-73,96-97,120-121,144-145,168-169"}},
		{"four other policy options set", func(t *testing.T) fixture {
			return smtFixture(t, smtKubelet("0-3,8-11", otherOpts))
		}, "0-1,8-9", []string{"smt-full-pcpus-only", "pod spec: whole-core CPU counts"}},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			fx := c.build(t)
			var ce *ContractError
			if !asContractError(CheckContract(fx.src, mustShared(t, c.share), cpuset.Set{}), &ce) {
				t.Fatal("want a refusal")
			}
			short := ce.Short()
			for _, w := range c.want {
				if !strings.Contains(short, w) {
					t.Errorf("the pod message lacks %q (cut?):\n%s", w, short)
				}
			}
		})
	}
}

// TestParseBoolFlagIsStrconv: the kubelet parses its bool flags and option
// values with strconv.ParseBool, which has no "yes".
func TestParseBoolFlagIsStrconv(t *testing.T) {
	for in, want := range map[string]bool{"1": true, "t": true, "T": true, "TRUE": true, "true": true, "True": true,
		"0": false, "f": false, "F": false, "FALSE": false, "false": false, "False": false} {
		if got, ok := parseKubeletBool(in); !ok || got != want {
			t.Errorf("parseKubeletBool(%q) = %v, %v, want %v, true", in, got, ok, want)
		}
	}
	for _, in := range []string{"yes", "no", "y", "n", "tRUE", "on", ""} {
		if _, ok := parseKubeletBool(in); ok {
			t.Errorf("parseKubeletBool(%q) accepted, the kubelet rejects it", in)
		}
	}
}

// TestSMTFullPCPUsOnlyYesFails: the kubelet will not start with "yes", so the
// row must not pass it.
func TestSMTFullPCPUsOnlyYesFails(t *testing.T) {
	fx := smtFixture(t, smtKubelet("0-3,8-11", "cpuManagerPolicyOptions:\n  full-pcpus-only: \"yes\"\n"))
	if c := checkNamed(t, contractChecks(t, fx, "0-1,8-9"), "smt-full-pcpus-only"); c.Status != Fail {
		t.Fatalf("smt-full-pcpus-only = %s (%s), want FAIL for \"yes\"", c.Status, c.Observed)
	}
}

const smtConfigZOption = `{"kubeletconfig":{"cpuManagerPolicy":"static","reservedSystemCPUs":"0-3,8-11",` +
	`"cpuManagerPolicyOptions":{"full-pcpus-only":"true"}}}` + "\n"

// TestConfigZComparesFullPCPUsOnlyOnlyOnSMT: the option is set only on the
// kubelet command line (the file lacks it) and /configz shows it. On an SMT
// node that is a disagreement. On a node without SMT the option does nothing,
// so it must not refuse hot pods there.
func TestConfigZComparesFullPCPUsOnlyOnlyOnSMT(t *testing.T) {
	for _, c := range []struct {
		name       string
		stride     int
		wantRefuse bool
	}{
		{"SMT node", 8, true},
		{"node without SMT (Graviton)", 0, false},
	} {
		t.Run(c.name, func(t *testing.T) {
			fx := smtFixture(t, smtKubelet("0-3,8-11", ""))
			writeSiblingFiles(t, fx.src.SysRoot, 16, c.stride)
			fx.src.ConfigZ = filepath.Join(fx.root, "configz.json")
			if err := os.WriteFile(fx.src.ConfigZ, []byte(smtConfigZOption), 0o644); err != nil {
				t.Fatal(err)
			}
			z := checkNamed(t, contractChecks(t, fx, "0-1,8-9"), "kubelet-configz")
			if (z.Status == Fail) != c.wantRefuse {
				t.Fatalf("kubelet-configz = %s (%s), want refusal=%v", z.Status, z.Observed, c.wantRefuse)
			}
			err := CheckContract(fx.src, mustShared(t, "0-1,8-9"), cpuset.Set{})
			if c.wantRefuse != (err != nil && strings.Contains(err.Error(), "cpuManagerPolicyOptions")) {
				t.Fatalf("hot refusal = %v, want a cpuManagerPolicyOptions refusal=%v", err, c.wantRefuse)
			}
		})
	}
}

// TestSMTKernelSiblingFormats: thread_siblings_list as the kernel writes it,
// as a range ("0-1") and with consecutive numbering (0,1 / 2,3).
func TestSMTKernelSiblingFormats(t *testing.T) {
	fx := smtFixture(t, smtKubelet("0-3", smtPolicyOpts))
	for c := 0; c < 16; c++ {
		first := c &^ 1
		text := fmt.Sprintf("%d-%d\n", first, first+1)
		if c%4 >= 2 {
			text = fmt.Sprintf("%d,%d\n", first, first+1)
		}
		path := filepath.Join(fx.src.SysRoot, "devices/system/cpu", fmt.Sprintf("cpu%d", c), "topology/thread_siblings_list")
		if err := os.WriteFile(path, []byte(text), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	for _, shared := range []string{"0-1", "0-3"} {
		if c := checkNamed(t, contractChecks(t, fx, shared), "smt-whole-cores"); c.Status != Pass {
			t.Errorf("shared %s: smt-whole-cores = %s (%s), want PASS for cores 0-1 and 2-3", shared, c.Status, c.Observed)
		}
	}
	// CPU 0 alone splits the core 0-1.
	c := checkNamed(t, contractChecks(t, fx, "0"), "smt-whole-cores")
	if c.Status != Fail || !strings.Contains(c.Fix, "0-1") {
		t.Fatalf("shared 0: smt-whole-cores = %s, fix %q, want FAIL with 0-1", c.Status, c.Fix)
	}
}

// TestNoSMTIgnoresTheKubeletArgv: the option does nothing on a node without
// SMT, so a kubelet argv that turns it off there must not refuse hot pods.
// It pins behaviour (the earlier reader never looked at /proc); it is not a
// red-then-green test.
func TestNoSMTIgnoresTheKubeletArgv(t *testing.T) {
	fx := smtFixture(t, smtKubelet("0-3,8-11", smtPolicyOpts))
	writeSiblingFiles(t, fx.src.SysRoot, 16, 0)
	writeKubelet(t, fx, optFlag+"full-pcpus-only=false")
	if err := CheckContract(fx.src, mustShared(t, "0-1,8-9"), cpuset.Set{}); err != nil {
		t.Fatalf("no SMT, no new refusal: %v", err)
	}
}

// TestArgvFixSurvivesThePodMessage: the file has full-pcpus-only "true", the
// kubelet's argv turns it off. The pod message names the source and keeps the
// whole fix.
func TestArgvFixSurvivesThePodMessage(t *testing.T) {
	fx := smtFixture(t, smtKubelet("0-3,8-11", smtPolicyOpts))
	writeKubelet(t, fx, optFlag+"full-pcpus-only=false")
	var ce *ContractError
	if !asContractError(CheckContract(fx.src, mustShared(t, "0-1,8-9"), cpuset.Set{}), &ce) {
		t.Fatal("want a refusal")
	}
	short := ce.Short()
	// What was expected may give way in the pod line; what was seen and the fix may not.
	for _, w := range []string{"smt-full-pcpus-only", `full-pcpus-only "false" (kubelet argv pid 977)`, "pod spec: whole-core CPU counts"} {
		if !strings.Contains(short, w) {
			t.Errorf("the pod message lacks %q (cut?):\n%s", w, short)
		}
	}
}

// domainSets is the shared list and the reserved list of a 192-CPU node
// (CPU n and n+96 are one core) with one split core per domain: n domains
// of 12 CPUs, the first CPU of each shared, its core's first two reserved.
func domainSets(n int) (shared, reserved, irq string) {
	var s, r, q []string
	for d := 0; d < n; d++ {
		c := d * 12
		s = append(s, fmt.Sprint(c))
		r = append(r, fmt.Sprintf("%d-%d", c, c+1))
		q = append(q, fmt.Sprint(c+1))
	}
	return strings.Join(s, ","), strings.Join(r, ","), strings.Join(q, ",") + "\n"
}

func domainFixture(t *testing.T, kubelet, irq string) fixture {
	t.Helper()
	nic := fixIRQ{n: 40, requested: irq, effective: irq}
	fx := writeFixture(t, "0-191\n", "", "", kubelet, "", "", []fixNIC{{name: "eth0", irqs: []fixIRQ{nic}}}, nil)
	writeSiblingFiles(t, fx.src.SysRoot, 192, 96)
	return fx
}

// TestSMTShortMessageNeverCutsTheFix: with 5 and 8 split cores on a 192-CPU
// node the completed sets do not fit the pod line. The message must still give
// the fix (the whole sets, or where they are) and name every failed row; the
// whole sets stay in the detail that explain and the plugin log print.
func TestSMTShortMessageNeverCutsTheFix(t *testing.T) {
	for _, n := range []int{5, 8} {
		t.Run(fmt.Sprintf("%d domains", n), func(t *testing.T) {
			shared, reserved, irq := domainSets(n)
			fx := domainFixture(t, smtKubelet(reserved, smtPolicyOpts), irq)
			var ce *ContractError
			if !asContractError(CheckContract(fx.src, mustShared(t, shared), cpuset.Set{}), &ce) {
				t.Fatal("want a refusal")
			}
			short := ce.Short()
			for _, w := range []string{"smt-whole-cores", "sharedCpus (plugin config)", "reservedSystemCPUs (kubelet config)"} {
				if !strings.Contains(short, w) {
					t.Errorf("the pod message lacks %q:\n%s", w, short)
				}
			}
			if strings.Contains(short, "...") {
				t.Errorf("the pod message was cut:\n%s", short)
			}
			last := fmt.Sprintf("%d-%d", (n-1)*12+96, (n-1)*12+97)
			whole := checkNamed(t, contractChecks(t, fx, shared), "smt-whole-cores")
			if !strings.Contains(whole.Detail, last) {
				t.Errorf("the detail lacks the completed reserved set (%s):\n%s", last, whole.Detail)
			}
		})
	}
}

// TestSMTShortMessageNamesEveryFailedRow: two SMT rows and the NIC row fail
// together on a node with long lists. The total cap must not drop a row.
func TestSMTShortMessageNamesEveryFailedRow(t *testing.T) {
	shared, reserved, _ := domainSets(4)
	fx := domainFixture(t, smtKubelet(reserved, ""), "5\n")
	var ce *ContractError
	if !asContractError(CheckContract(fx.src, mustShared(t, shared), cpuset.Set{}), &ce) {
		t.Fatal("want a refusal")
	}
	short := ce.Short()
	for _, w := range []string{"smt-whole-cores", "smt-full-pcpus-only", "nic-irq-affinity", "pod spec: whole-core CPU counts", "sharedCpus (plugin config)"} {
		if !strings.Contains(short, w) {
			t.Errorf("the pod message lacks %q:\n%s", w, short)
		}
	}
}

// TestConfigZOptionUsesTheKubeletsBoolForms: "1", "True" and "true" are one
// value to the kubelet, so /configz and the file agree when they differ only
// in the spelling; a real difference still disagrees.
func TestConfigZOptionUsesTheKubeletsBoolForms(t *testing.T) {
	for _, c := range []struct {
		file, live string
		want       Status
	}{
		{"1", "true", Pass}, {"True", "true", Pass}, {"true", "T", Pass}, {"false", "0", Pass},
		{"1", "false", Fail}, {"true", "", Fail},
	} {
		t.Run(c.file+" vs "+c.live, func(t *testing.T) {
			fx := smtFixture(t, smtKubelet("0-3,8-11", "cpuManagerPolicyOptions:\n  full-pcpus-only: \""+c.file+"\"\n"))
			fx.src.ConfigZ = filepath.Join(fx.root, "configz.json")
			z := `{"kubeletconfig":{"cpuManagerPolicy":"static","reservedSystemCPUs":"0-3,8-11","cpuManagerPolicyOptions":{"full-pcpus-only":"` + c.live + `"}}}` + "\n"
			if err := os.WriteFile(fx.src.ConfigZ, []byte(z), 0o644); err != nil {
				t.Fatal(err)
			}
			got := checkNamed(t, contractChecks(t, fx, "0-1,8-9"), "kubelet-configz")
			if got.Status != c.want {
				t.Fatalf("kubelet-configz = %s (%s), want %s", got.Status, got.Observed, c.want)
			}
		})
	}
}
