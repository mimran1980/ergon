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

// writeProc adds a process to the fixture's proc tree: /proc/<pid>/comm and the
// NUL-separated, already expanded /proc/<pid>/cmdline.
func writeProc(t *testing.T, fx fixture, pid int, comm string, argv ...string) {
	t.Helper()
	dir := filepath.Join(fx.src.ProcRoot, fmt.Sprint(pid))
	if err := os.MkdirAll(dir, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "comm"), []byte(comm+"\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "cmdline"), []byte(strings.Join(argv, "\x00")+"\x00"), 0o644); err != nil {
		t.Fatal(err)
	}
}

// writeKubelet puts a kubelet and some other processes in the proc tree.
func writeKubelet(t *testing.T, fx fixture, flags ...string) {
	t.Helper()
	writeProc(t, fx, 1, "systemd", "/sbin/init")
	writeProc(t, fx, 411, "containerd", "/usr/bin/containerd")
	writeProc(t, fx, 977, "kubelet", append([]string{"/usr/bin/kubelet", "--v=2"}, flags...)...)
}

func rowOf(t *testing.T, fx fixture, name string) Check {
	t.Helper()
	return checkNamed(t, contractChecks(t, fx, "0-1,8-9"), name)
}

const optFlag = "--cpu-manager-policy-options="

// TestKubeletArgvSource: the running kubelet's real argv (the host proc tree
// the plugin already mounts) is read as the kubelet reads it, with no shell or
// systemd parsing: the flags are already expanded and NUL separated.
func TestKubeletArgvSource(t *testing.T) {
	cases := []struct {
		name  string
		file  string // the kubelet file's policy options
		flags []string
		want  Status
		text  string
	}{
		{"argv false over a file true", smtPolicyOpts, []string{optFlag + "full-pcpus-only=false"}, Fail, "kubelet argv"},
		{"flag and value as two words", smtPolicyOpts, []string{"--cpu-manager-policy-options", "full-pcpus-only=false"}, Fail, "kubelet argv"},
		{"argv true", smtPolicyOpts, []string{optFlag + "full-pcpus-only=true"}, Pass, "kubelet argv"},
		{"argv names only another option, so the map is replaced", smtPolicyOpts, []string{optFlag + "align-by-socket=true"}, Fail, "kubelet argv"},
		{"two uses, one pair each", smtPolicyOpts, []string{optFlag + "align-by-socket=true", optFlag + "full-pcpus-only=true"}, Pass, "kubelet argv"},
		{"two uses, the later one turns it off", smtPolicyOpts, []string{optFlag + "full-pcpus-only=true", optFlag + "full-pcpus-only=false"}, Fail, "kubelet argv"},
		// NewMapStringStringNoSplit (kubelet 1.33 to 1.36): a comma is not a
		// separator, so these values are not a bool and the option is off.
		{"comma, option first", smtPolicyOpts, []string{optFlag + "full-pcpus-only=true,align-by-socket=true"}, Fail, "kubelet argv"},
		{"comma, option last", smtPolicyOpts, []string{optFlag + "align-by-socket=true,full-pcpus-only=true"}, Fail, "kubelet argv"},
		{"argv value with spaces around the pair", smtPolicyOpts, []string{optFlag + " full-pcpus-only = true "}, Pass, "kubelet argv"},
		// kubeadm: the flags are only in argv, the file has no option.
		{"kubeadm: option only in argv", "", []string{optFlag + "full-pcpus-only=true"}, Pass, "kubelet argv"},
		{"kubeadm: no option anywhere", "", []string{"--node-ip=10.0.0.1"}, Fail, "unset"},
		// EKS AL2023: nodeadm's variable is already expanded in cmdline.
		{"EKS AL2023: NODEADM_KUBELET_ARGS expanded", smtPolicyOpts, []string{"--config=/etc/kubernetes/kubelet/config.json", "--config-dir=/etc/kubernetes/kubelet/config.json.d", optFlag + "full-pcpus-only=false"}, Fail, "kubelet argv"},
		{"no flag for the option keeps the file", smtPolicyOpts, []string{"--node-ip=10.0.0.1", "--address=::"}, Pass, "kubelet file"},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			fx := smtFixture(t, smtKubelet("0-3,8-11", c.file))
			writeKubelet(t, fx, c.flags...)
			row := rowOf(t, fx, "smt-full-pcpus-only")
			if row.Status != c.want || !strings.Contains(row.Observed+" "+row.Detail, c.text) {
				t.Fatalf("smt-full-pcpus-only = %s (%s), want %s with %q", row.Status, row.Observed, c.want, c.text)
			}
		})
	}
}

// TestKubeletArgvReservedCPUs: --reserved-cpus in the running argv is the
// reserved set the whole-core row checks.
func TestKubeletArgvReservedCPUs(t *testing.T) {
	fx := smtFixture(t, smtKubelet("0-3,8-11", smtPolicyOpts))
	writeKubelet(t, fx, "--reserved-cpus=0-3")
	if c := rowOf(t, fx, "smt-whole-cores"); c.Status != Fail || !strings.Contains(c.Detail, "reservedSystemCPUs") {
		t.Fatalf("smt-whole-cores = %s (%s), want FAIL for argv reserved 0-3", c.Status, c.Detail)
	}
	fx = smtFixture(t, smtKubelet("0-3", smtPolicyOpts))
	writeKubelet(t, fx, "--reserved-cpus", "0-3,8-11")
	if c := rowOf(t, fx, "smt-whole-cores"); c.Status != Pass {
		t.Fatalf("smt-whole-cores = %s (%s), want PASS for argv reserved 0-3,8-11", c.Status, c.Observed)
	}
}

// TestKubeletInvisible: with no kubelet process in the proc tree and no
// configz, flag overrides cannot be verified. That is said (explain shows it),
// and it refuses a hot pod only when the file itself has the option off.
func TestKubeletInvisible(t *testing.T) {
	fx := smtFixture(t, smtKubelet("0-3,8-11", smtPolicyOpts))
	writeProc(t, fx, 1, "systemd", "/sbin/init")
	row := rowOf(t, fx, "smt-full-pcpus-only")
	if row.Status != Pass {
		t.Fatalf("smt-full-pcpus-only = %s (%s), want PASS: the file says it is on", row.Status, row.Observed)
	}
	for _, w := range []string{"unverifiable", "no kubelet process found", "hostContract.proc", "hostContract.kubeletConfigZ"} {
		if !strings.Contains(row.Observed, w) {
			t.Errorf("observed lacks %q: %s", w, row.Observed)
		}
	}
	if err := CheckContract(fx.src, mustShared(t, "0-1,8-9"), cpuset.Set{}); err != nil {
		t.Fatalf("an unverifiable kubelet must not refuse when the file is right: %v", err)
	}
	fx = smtFixture(t, smtKubelet("0-3,8-11", "cpuManagerPolicyOptions:\n  full-pcpus-only: \"false\"\n"))
	writeProc(t, fx, 1, "systemd", "/sbin/init")
	if row := rowOf(t, fx, "smt-full-pcpus-only"); row.Status != Fail {
		t.Fatalf("smt-full-pcpus-only = %s, want FAIL: the file says it is off", row.Status)
	}
}

// TestConfigZIsAuthoritative: /configz is the merged configuration the kubelet
// runs with. When mounted it wins over the file and over argv, and a
// disagreement is said.
func TestConfigZIsAuthoritative(t *testing.T) {
	z := func(v string) string {
		return `{"kubeletconfig":{"cpuManagerPolicy":"static","reservedSystemCPUs":"0-3,8-11",` +
			`"cpuManagerPolicyOptions":{"full-pcpus-only":"` + v + `"}}}` + "\n"
	}
	cases := []struct {
		name, file, configz string
		flags               []string
		want                Status
		text                string
	}{
		{"configz false over a file true", smtPolicyOpts, z("false"), nil, Fail, "configz"},
		{"configz true, file true", smtPolicyOpts, z("true"), nil, Pass, "configz"},
		// argv is live, configz is a static copy that may be stale: a
		// disagreement fails and names both.
		{"stale configz true against a live argv false", smtPolicyOpts, z("true"), []string{optFlag + "full-pcpus-only=false"}, Fail, "refresh"},
		{"configz false against a live argv true", smtPolicyOpts, z("false"), []string{optFlag + "full-pcpus-only=true"}, Fail, "refresh"},
		{"configz and argv agree", smtPolicyOpts, z("true"), []string{optFlag + "full-pcpus-only=true"}, Pass, "configz"},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			fx := smtFixture(t, smtKubelet("0-3,8-11", c.file))
			fx.src.ConfigZ = filepath.Join(fx.root, "configz.json")
			if err := os.WriteFile(fx.src.ConfigZ, []byte(c.configz), 0o644); err != nil {
				t.Fatal(err)
			}
			if c.flags != nil {
				writeKubelet(t, fx, c.flags...)
			}
			row := rowOf(t, fx, "smt-full-pcpus-only")
			if row.Status != c.want || !strings.Contains(row.Observed+" "+row.Detail, c.text) {
				t.Fatalf("smt-full-pcpus-only = %s (%s | %s), want %s with %q", row.Status, row.Observed, row.Detail, c.want, c.text)
			}
		})
	}
}

// TestNestedKubeletConfigFile: the {"kubeletconfig": {...}} form is read for
// this check wherever the kubelet file is read. It pins behaviour that was
// already there (the file reader unwrapped it before the redesign); it is not
// a red-then-green test.
func TestNestedKubeletConfigFile(t *testing.T) {
	nested := func(v string) string {
		return `{"kubeletconfig":{"kind":"KubeletConfiguration","apiVersion":"kubelet.config.k8s.io/v1beta1",` +
			`"cpuManagerPolicy":"static","reservedSystemCPUs":"0-3,8-11","cpuManagerPolicyOptions":{"full-pcpus-only":"` + v + `"}}}` + "\n"
	}
	for v, want := range map[string]Status{"true": Pass, "false": Fail} {
		fx := smtFixture(t, nested(v))
		if row := rowOf(t, fx, "smt-full-pcpus-only"); row.Status != want {
			t.Errorf("nested file with %s: smt-full-pcpus-only = %s (%s), want %s", v, row.Status, row.Observed, want)
		}
	}
}

// TestNosmtNodeIsNotSMT: thread_siblings_list also names offline threads. A
// node booted with nosmt is not an SMT node: both rows are skipped.
func TestNosmtNodeIsNotSMT(t *testing.T) {
	fx := smtFixture(t, smtKubelet("0-3", ""))
	// CPUs 8-15, the second threads, are offline; the sibling files still pair them.
	if err := os.WriteFile(filepath.Join(fx.src.SysRoot, "devices/system/cpu/online"), []byte("0-7\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	for _, n := range []string{"smt-whole-cores", "smt-full-pcpus-only"} {
		if c := rowOf(t, fx, n); c.Status != Skip {
			t.Errorf("%s = %s (%s), want SKIP on a nosmt node", n, c.Status, c.Observed)
		}
	}
}

// TestLegacyOverridesKeepTheOldReading: the kubelet-overrides row reads its
// files as it did before the SMT rows, on every node: a flag without a value
// is skipped, never a failure.
func TestLegacyOverridesKeepTheOldReading(t *testing.T) {
	for _, smt := range []bool{true, false} {
		for name, body := range map[string]string{
			"policy flag without a value":  "--v=2 --cpu-manager-policy\n",
			"quota flag, no bool":          "--cpu-cfs-quota maybe\n",
			"option flag without a value":  "--cpu-manager-policy-options\n",
			"an open quote":                "--v=2 \"oops\n",
			"flags in an environment line": "KUBELET_EXTRA_ARGS=\"--v=2\"\n",
		} {
			t.Run(fmt.Sprintf("smt=%v/%s", smt, name), func(t *testing.T) {
				fx := smtFixture(t, smtKubelet("0-3,8-11", smtPolicyOpts))
				if !smt {
					writeSiblingFiles(t, fx.src.SysRoot, 16, 0)
				}
				fx.src.Overrides = filepath.Join(fx.root, "overrides")
				if err := os.WriteFile(fx.src.Overrides, []byte(body), 0o644); err != nil {
					t.Fatal(err)
				}
				if ov := rowOf(t, fx, "kubelet-overrides"); ov.Status != Pass {
					t.Fatalf("kubelet-overrides = %s (%s), want PASS", ov.Status, ov.Observed)
				}
			})
		}
	}
}

// TestHostileProcTree: an enormous cmdline, a zombie with an empty cmdline, a
// pid directory without files, a non-numeric entry and a process that is not a
// kubelet are all opened (they have the lowest pids, and every process is
// looked at), without a panic, a long wait or a false verdict. The oversize
// kubelet cannot be read, so it is said, and the real kubelet decides.
func TestHostileProcTree(t *testing.T) {
	fx := smtFixture(t, smtKubelet("0-3,8-11", smtPolicyOpts))
	writeProc(t, fx, 970, "kubelet", append([]string{"/usr/bin/kubelet"}, strings.Repeat("--x=y ", 400000))...)
	writeProc(t, fx, 971, "bash", "/bin/bash", "-c", "echo kubelet "+optFlag+"full-pcpus-only=false")
	writeProc(t, fx, 972, "kubelet")
	if err := os.WriteFile(filepath.Join(fx.src.ProcRoot, "972", "cmdline"), nil, 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(filepath.Join(fx.src.ProcRoot, "973"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(filepath.Join(fx.src.ProcRoot, "self"), 0o755); err != nil {
		t.Fatal(err)
	}
	writeProc(t, fx, 977, "kubelet", "/usr/bin/kubelet", optFlag+"full-pcpus-only=true")
	row := rowOf(t, fx, "smt-full-pcpus-only")
	if row.Status != Pass || !strings.Contains(row.Observed+row.Detail, "longer than") {
		t.Fatalf("smt-full-pcpus-only = %s (%s), want PASS from pid 977 with the oversize cmdline said", row.Status, row.Observed)
	}
}

// TestKubeletProcessDiscovery: the kubelet is found by its argv, not only by
// a comm of exactly "kubelet": a wrapper or versioned binary, hyperkube with a
// subcommand, and a comm cut at 15 characters. A tree that has no kubelet is
// said ("no kubelet process found") and is not a silent pass from the file.
func TestKubeletProcessDiscovery(t *testing.T) {
	off := optFlag + "full-pcpus-only=false"
	cases := []struct {
		name string
		comm string
		argv []string
		want Status
		text string
	}{
		{"versioned binary", "kubelet-1.33", []string{"/opt/k/kubelet-1.33", off}, Fail, "kubelet argv"},
		{"wrapper", "kubelet-wrapper", []string{"/usr/local/bin/kubelet-wrapper", off}, Fail, "kubelet argv"},
		{"hyperkube subcommand", "hyperkube", []string{"/usr/bin/hyperkube", "kubelet", off}, Fail, "kubelet argv"},
		{"comm cut at 15 characters", "kubelet-wrapper-", []string{"/usr/bin/kubelet-wrapper-with-long-name", off}, Fail, "kubelet argv"},
		{"a process that only mentions kubelet", "bash", []string{"/bin/bash", "-c", "kubelet " + off}, Pass, "no kubelet process found"},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			fx := smtFixture(t, smtKubelet("0-3,8-11", smtPolicyOpts))
			writeProc(t, fx, 1, "systemd", "/sbin/init")
			writeProc(t, fx, 977, c.comm, c.argv...)
			row := rowOf(t, fx, "smt-full-pcpus-only")
			if row.Status != c.want || !strings.Contains(row.Observed+" "+row.Detail, c.text) {
				t.Fatalf("smt-full-pcpus-only = %s (%s), want %s with %q", row.Status, row.Observed, c.want, c.text)
			}
		})
	}
}

// TestDetailNoteOnlyWhenArgvLacksTheOption: the note "has no option flag, so
// the file's options stand" is only true when the argv has none.
func TestDetailNoteOnlyWhenArgvLacksTheOption(t *testing.T) {
	const stands = "has no --cpu-manager-policy-options"
	fx := smtFixture(t, smtKubelet("0-3,8-11", smtPolicyOpts))
	writeKubelet(t, fx, optFlag+"full-pcpus-only=false")
	row := rowOf(t, fx, "smt-full-pcpus-only")
	if strings.Contains(row.Observed+" "+row.Detail, stands) {
		t.Errorf("the argv carries the option but the detail says it has none: %s", row.Detail)
	}
	fx = smtFixture(t, smtKubelet("0-3,8-11", smtPolicyOpts))
	writeKubelet(t, fx, "--node-ip=10.0.0.1")
	row = rowOf(t, fx, "smt-full-pcpus-only")
	if !strings.Contains(row.Observed, stands) {
		t.Errorf("the argv has no option flag and the row does not say the file's options stand: %s", row.Observed)
	}
}

// TestAllKubeletsAreEvaluated: a zombie with an empty cmdline at a low pid
// does not hide the real kubelet, and when several kubelets disagree the row
// fails naming the one that has the option off.
func TestAllKubeletsAreEvaluated(t *testing.T) {
	fx := smtFixture(t, smtKubelet("0-3,8-11", smtPolicyOpts))
	writeProc(t, fx, 500, "kubelet")
	if err := os.WriteFile(filepath.Join(fx.src.ProcRoot, "500", "cmdline"), nil, 0o644); err != nil {
		t.Fatal(err)
	}
	writeProc(t, fx, 900, "kubelet", "/usr/bin/kubelet", optFlag+"full-pcpus-only=false")
	if row := rowOf(t, fx, "smt-full-pcpus-only"); row.Status != Fail || !strings.Contains(row.Observed, "pid 900") {
		t.Fatalf("zombie before the real kubelet: %s (%s), want FAIL naming pid 900", row.Status, row.Observed)
	}
	fx = smtFixture(t, smtKubelet("0-3,8-11", smtPolicyOpts))
	writeProc(t, fx, 410, "kubelet", "/usr/bin/kubelet", optFlag+"full-pcpus-only=true")
	writeProc(t, fx, 4000, "kubelet", "/usr/bin/kubelet", optFlag+"full-pcpus-only=false")
	row := rowOf(t, fx, "smt-full-pcpus-only")
	if row.Status != Fail || !strings.Contains(row.Observed, "pid 4000") || !strings.Contains(row.Detail, "disagree") {
		t.Fatalf("two kubelets: %s (%s | %s), want FAIL naming pid 4000 and saying they disagree", row.Status, row.Observed, row.Detail)
	}
}

// TestEmptyArgvWordsStay: an empty value is a word. "--reserved-cpus" ""
// must not make the flag take the next flag as its value.
func TestEmptyArgvWordsStay(t *testing.T) {
	fx := smtFixture(t, smtKubelet("0-3,8-11", smtPolicyOpts))
	writeKubelet(t, fx, "--reserved-cpus", "", optFlag+"full-pcpus-only=false")
	if row := rowOf(t, fx, "smt-full-pcpus-only"); row.Status != Fail {
		t.Fatalf("smt-full-pcpus-only = %s (%s), want FAIL: the option flag is not a value of --reserved-cpus", row.Status, row.Observed)
	}
}

// TestArgvNamesAnotherConfigFile: the kubelet's --config and --config-dir are
// named by host path. When they are not the mounted files, the file's options
// are not the kubelet's and "the file's options stand" must not pass.
func TestArgvNamesAnotherConfigFile(t *testing.T) {
	eks := []string{"--config=/etc/kubernetes/kubelet/config.json", "--config-dir=/etc/kubernetes/kubelet/config.json.d"}
	cases := []struct {
		name          string
		cfgHost, dirH string
		dirMounted    bool
		want          Status
		text          string
	}{
		{"chart default mount, EKS argv", "/var/lib/kubelet/config.yaml", "", false, Fail, "hostContract.kubeletConfig"},
		{"the right file but the drop-ins are not mounted", "/etc/kubernetes/kubelet/config.json", "", false, Fail, "config-dir"},
		{"the right file and drop-ins", "/etc/kubernetes/kubelet/config.json", "/etc/kubernetes/kubelet/config.json.d", true, Pass, "kubelet file"},
		{"host path unknown: said, not refused", "", "", true, Pass, "--kubelet-config-host-path"},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			fx := smtFixture(t, smtKubelet("0-3,8-11", smtPolicyOpts))
			fx.src.KubeletConfigHostPath, fx.src.KubeletConfigDirHostPath = c.cfgHost, c.dirH
			if c.dirMounted {
				dir := filepath.Join(fx.root, "config.json.d")
				if err := os.MkdirAll(dir, 0o755); err != nil {
					t.Fatal(err)
				}
				fx.src.KubeletConfigDir = dir
			}
			writeKubelet(t, fx, eks...)
			row := rowOf(t, fx, "smt-full-pcpus-only")
			if row.Status != c.want || !strings.Contains(row.Observed+" "+row.Detail+" "+row.Fix, c.text) {
				t.Fatalf("smt-full-pcpus-only = %s (%s | %s), want %s with %q", row.Status, row.Observed, row.Detail, c.want, c.text)
			}
		})
	}
}

// TestRowsAgreeOnTheEffectiveKubelet: a kubeadm flag that is only in argv,
// with a fresh /configz that shows it, passes smt-full-pcpus-only and
// kubelet-configz alike; argv --reserved-cpus feeds the other rows too.
func TestRowsAgreeOnTheEffectiveKubelet(t *testing.T) {
	fx := smtFixture(t, smtKubelet("0-3,8-11", ""))
	fx.src.ConfigZ = filepath.Join(fx.root, "configz.json")
	if err := os.WriteFile(fx.src.ConfigZ, []byte(smtConfigZOption), 0o644); err != nil {
		t.Fatal(err)
	}
	writeKubelet(t, fx, optFlag+"full-pcpus-only=true")
	for _, n := range []string{"smt-full-pcpus-only", "kubelet-configz"} {
		if c := rowOf(t, fx, n); c.Status != Pass {
			t.Errorf("%s = %s (%s), want PASS", n, c.Status, c.Observed)
		}
	}
	if err := CheckContract(fx.src, mustShared(t, "0-1,8-9"), cpuset.Set{}); err != nil {
		t.Fatalf("an argv-only flag with a fresh configz must not refuse: %v", err)
	}

	// The file reserves half cores; the running kubelet's argv reserves whole ones.
	fx = smtFixture(t, smtKubelet("0-3", smtPolicyOpts))
	writeKubelet(t, fx, "--reserved-cpus=0-3,8-11")
	if err := CheckContract(fx.src, mustShared(t, "0-1,8-9"), cpuset.Set{}); err != nil {
		t.Fatalf("the argv's reserved CPUs must feed every row: %v", err)
	}
}

// TestProcScanIsCapped: the number of /proc entries looked at is capped as
// they are read, so a kubelet past the cap is not found.
func TestProcScanIsCapped(t *testing.T) {
	old := maxProcEntries
	maxProcEntries = 5
	defer func() { maxProcEntries = old }()
	fx := smtFixture(t, smtKubelet("0-3,8-11", smtPolicyOpts))
	for pid := 100; pid < 130; pid++ {
		writeProc(t, fx, pid, "kubelet", "/usr/bin/kubelet", optFlag+"full-pcpus-only=false")
	}
	row := rowOf(t, fx, "smt-full-pcpus-only")
	if n := strings.Count(row.Detail, "kubelet argv pid"); row.Status != Fail || n < 1 || n > 5 {
		t.Fatalf("smt-full-pcpus-only = %s with %d kubelets listed, want at most 5 of the 30 read", row.Status, n)
	}
}
