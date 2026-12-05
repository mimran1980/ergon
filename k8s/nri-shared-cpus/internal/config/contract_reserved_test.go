// SPDX-License-Identifier: Apache-2.0

package config

import (
	"os"
	"strings"
	"testing"

	"github.com/mimran1980/ergon/k8s/nri-shared-cpus/internal/cpuset"
)

const nodeCfg = "/var/lib/kubelet/config.yaml"

// The reserved set decides every shared-CPU opt-in, hot or not. The fixture's
// file reserves 0-2 and the shared CPUs are 0-1; each case leaves the reserved
// set unknown or wrong behind that good file. The passing cases are nodes that
// must not start refusing.
func TestReservedSetBehindAGoodFile(t *testing.T) {
	kubelet := func(pid int, argv ...string) func(*testing.T, *fixture) {
		return func(t *testing.T, fx *fixture) { writeProc(t, *fx, pid, "kubelet", argv...) }
	}
	overrides := func(body string) func(*testing.T, *fixture) {
		return func(t *testing.T, fx *fixture) {
			fx.src.Overrides = fx.root + "/overrides"
			if err := os.WriteFile(fx.src.Overrides, []byte(body), 0o644); err != nil {
				t.Fatal(err)
			}
		}
	}
	all := func(edits ...func(*testing.T, *fixture)) func(*testing.T, *fixture) {
		return func(t *testing.T, fx *fixture) {
			for _, e := range edits {
				e(t, fx)
			}
		}
	}
	hostPath := func(_ *testing.T, fx *fixture) { fx.src.KubeletConfigHostPath = nodeCfg }
	narrowFile := func(t *testing.T, fx *fixture) {
		if err := os.WriteFile(fx.src.KubeletConfig, []byte(staticKubelet("2", "true")), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	const bin = "/usr/bin/kubelet"
	cases := []struct {
		name string
		edit func(*testing.T, *fixture)
		want string // "" passes
	}{
		{"a --reserved-cpus that does not parse", kubelet(977, bin, "--reserved-cpus=zero"), "--reserved-cpus"},
		{"an argv the kubelet would reject", kubelet(977, bin, "--reserved-cpus=2", "--cpu-manager-policy-options=junk"), "kubelet pid 977"},
		{"a cmdline too long to read", kubelet(977, bin, strings.Repeat("--x=y ", 400000)), "longer than"},
		{"a wrapper with a lower pid and no flag", all(
			kubelet(400, "/usr/bin/kubelet-wrapper"),
			kubelet(977, bin, "--reserved-cpus=2")), "reserved-set mismatch"},
		{"a second kubelet that excludes them", all(
			kubelet(400, bin, "--reserved-cpus=0-2"),
			kubelet(977, bin, "--reserved-cpus=2")), "reserved-set mismatch"},
		{"another --config than the mounted file", all(hostPath,
			kubelet(977, bin, "--config=/etc/other.yaml")), "--config is \"/etc/other.yaml\""},
		{"no --config at all", all(hostPath, kubelet(977, bin)), "--config is \"\""},
		{"a --config-dir that is not mounted", kubelet(977, bin, "--config-dir=/etc/kubelet.d"), "--config-dir /etc/kubelet.d"},
		{"an override that clears the flag", overrides("--reserved-cpus=\n"), "reserved-set mismatch"},
		{"a YAML override that clears the field", overrides("reservedSystemCPUs: \"\"\n"), "reserved-set mismatch"},
		{"a YAML override with a null field", overrides("reservedSystemCPUs:\n"), "reserved-set mismatch"},

		{"the flag holds them, whatever the file is", all(hostPath, narrowFile,
			kubelet(977, bin, "--config=/etc/other.yaml", "--reserved-cpus=0-2")), ""},
		{"the mounted file is the kubelet's", all(hostPath, kubelet(977, bin, "--config="+nodeCfg)), ""},
		{"a process only named like a kubelet", all(hostPath,
			kubelet(400, "/ko-app/kubelet-csr-approver", "-v=1"),
			kubelet(977, bin, "--config="+nodeCfg)), ""},
		{"the same beside a flag the file does not have", all(narrowFile,
			kubelet(400, "/ko-app/kubelet-csr-approver", "-v=1"),
			kubelet(977, bin, "--reserved-cpus=0-2")), ""},
		{"a comment that names the field", overrides("# reservedSystemCPUs is set in the file\ncpuManagerPolicy: static\n"), ""},
	}
	for _, c := range cases {
		for _, smt := range []bool{false, true} {
			name := c.name
			if smt {
				name += "/smt"
			}
			t.Run(name, func(t *testing.T) {
				fx := tradingFixture(t)
				fx.src.ConfigZ, fx.src.Overrides = "", ""
				if smt {
					writeSiblingFiles(t, fx.src.SysRoot, 48, 24)
				}
				c.edit(t, &fx)
				shared := mustShared(t, "0-1")
				// Every other shared-CPU opt-in.
				err := CheckReservedSet(fx.src, shared)
				// A hot create: the reserved set's own rows only.
				checks, rerr := RunContract(fx.src, shared, cpuset.Set{})
				if rerr != nil {
					t.Fatal(rerr)
				}
				var hot []Check
				for _, row := range checks {
					if row.Status == Fail && (row.Name == "reserved-set" || row.Name == "kubelet-overrides") {
						hot = append(hot, row)
					}
				}
				if c.want == "" {
					if err != nil || len(hot) != 0 {
						t.Fatalf("want a pass, got %v and %v", err, hot)
					}
					return
				}
				wantRefusal(t, err, c.want)
				if len(hot) == 0 {
					t.Fatal("the hot contract passed its reserved-set rows")
				}
			})
		}
	}
}

// A host proc that cannot be opened, scanned to the end or read hides a
// kubelet's --reserved-cpus, so the set cannot be told. The shapes fail as
// root too.
func TestReservedSetBehindAnUnreadableProc(t *testing.T) {
	cases := []struct {
		name string
		edit func(*testing.T, *fixture)
		want string // "" passes
		// hotErr: the NIC walk cannot read this proc either, so the hot
		// check is an error and has no rows.
		hotErr bool
	}{
		{"a proc root that is not there", func(_ *testing.T, fx *fixture) {
			fx.src.ProcRoot = fx.root + "/gone"
		}, "cannot be opened", false},
		{"a proc root that cannot be listed", func(_ *testing.T, fx *fixture) {
			fx.src.ProcRoot = fx.src.KubeletConfig
		}, "not read to the end", true},
		{"a scan stopped at the cap", func(t *testing.T, fx *fixture) {
			old := maxProcEntries
			maxProcEntries = 2
			t.Cleanup(func() { maxProcEntries = old })
			for pid := 100; pid < 103; pid++ {
				writeProc(t, *fx, pid, "bash", "/bin/bash")
			}
		}, "not read to the end", false},
		{"a cmdline that cannot be read", func(t *testing.T, fx *fixture) {
			if err := os.MkdirAll(fx.src.ProcRoot+"/977/cmdline", 0o755); err != nil {
				t.Fatal(err)
			}
		}, "pid 977", false},
		{"a process that has exited", func(t *testing.T, fx *fixture) {
			if err := os.MkdirAll(fx.src.ProcRoot+"/977", 0o755); err != nil {
				t.Fatal(err)
			}
		}, "", false},
	}
	for _, c := range cases {
		for _, smt := range []bool{false, true} {
			name := c.name
			if smt {
				name += "/smt"
			}
			t.Run(name, func(t *testing.T) {
				fx := tradingFixture(t)
				fx.src.ConfigZ, fx.src.Overrides = "", ""
				if smt {
					writeSiblingFiles(t, fx.src.SysRoot, 48, 24)
				}
				c.edit(t, &fx)
				shared := mustShared(t, "0-1")
				err := CheckReservedSet(fx.src, shared)
				checks, rerr := RunContract(fx.src, shared, cpuset.Set{})
				if c.hotErr {
					wantRefusal(t, err, c.want)
					if rerr == nil {
						t.Fatal("the hot contract passed")
					}
					return
				}
				if rerr != nil {
					t.Fatal(rerr)
				}
				row := checkNamed(t, checks, "reserved-set")
				if c.want == "" {
					if err != nil || row.Status != Pass {
						t.Fatalf("want a pass, got %v and %v", err, row)
					}
					return
				}
				wantRefusal(t, err, c.want)
				if row.Status != Fail || !strings.Contains(row.Detail, c.want) {
					t.Fatalf("reserved-set = %s (%s), want FAIL with %q", row.Status, row.Detail, c.want)
				}
			})
		}
	}
}
