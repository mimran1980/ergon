// SPDX-License-Identifier: Apache-2.0

package nriplugin

import (
	"context"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"sync/atomic"
	"syscall"
	"testing"
	"time"

	"github.com/containerd/nri/pkg/api"

	"github.com/mimran1980/ergon/k8s/nri-shared-cpus/internal/config"
	"github.com/mimran1980/ergon/k8s/nri-shared-cpus/internal/cpuset"
	"github.com/mimran1980/ergon/k8s/nri-shared-cpus/internal/names"
)

// hotSources builds a node whose shared set is 0,4 and whose exclusive CPUs
// 1,5 are isolated. IRQ destination is the reserved set itself, because the
// helper CPUs are the whole reservation (the one-core shape, on two CPUs).
func hotSources(t *testing.T) config.Sources {
	t.Helper()
	root := t.TempDir()
	write := func(path, body string) {
		t.Helper()
		if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, []byte(body), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	sys := filepath.Join(root, "sys")
	proc := filepath.Join(root, "proc")
	write(filepath.Join(sys, "devices/system/cpu/online"), "0-7\n")
	write(filepath.Join(sys, "devices/system/cpu/isolated"), "1-3,5-7\n")
	write(filepath.Join(sys, "devices/system/cpu/nohz_full"), "1-3,5-7\n")
	if err := os.MkdirAll(filepath.Join(sys, "class/net/eth0/device/msi_irqs"), 0o755); err != nil {
		t.Fatal(err)
	}
	write(filepath.Join(sys, "class/net/eth0/device/msi_irqs/40"), "")
	write(filepath.Join(proc, "irq/40/smp_affinity_list"), "0\n")
	write(filepath.Join(proc, "irq/40/effective_affinity_list"), "0\n")
	kubelet := filepath.Join(root, "kubelet.yaml")
	write(kubelet, hotKubelet("\"0,4\"", "true"))
	return config.Sources{SysRoot: sys, ProcRoot: proc, KubeletConfig: kubelet}
}

func hotKubelet(reserved, quota string) string {
	return "cpuManagerPolicy: static\ncpuCFSQuota: " + quota + "\nreservedSystemCPUs: " + reserved + "\n"
}

func installContract(t *testing.T, src config.Sources) testPluginResult {
	t.Helper()
	p := testPlugin(t, "0,4")
	p.SetHostContract(func(shared, exclusive cpuset.Set) error {
		return config.CheckContract(src, shared, exclusive)
	})
	return p
}

func TestHotCreateCannotOptOutHook(t *testing.T) {
	src := hotSources(t)
	p := installContract(t, src)
	c := ctr("ctr-hot", "1,5", nil, map[string]string{names.MilliAnnotation: "250"})
	pod := pod()
	pod.Labels = map[string]string{names.LatencyLabel: names.LatencyHot}
	pod.Annotations = map[string]string{names.AffinityPrefix + "app": config.AffinityAll}
	_, _, err := p.CreateContainer(context.Background(), pod, c)
	if err == nil || !strings.Contains(err.Error(), "hot containers cannot select") {
		t.Fatalf("hot opt-out: %v", err)
	}
	t.Log("hot containers cannot select hook opt-out")

	pod.Annotations = nil
	adj, _, err := p.CreateContainer(context.Background(), pod, c)
	if err != nil {
		t.Fatal(err)
	}
	if adj == nil || len(adj.GetHooks().GetCreateRuntime()) == 0 {
		t.Fatal("hot container was created without the start-affinity hook")
	}
}

func TestHotCreateUsesTheNodeContract(t *testing.T) {
	src := hotSources(t)
	p := installContract(t, src)
	c := ctr("ctr-hot", "1,5", nil, map[string]string{names.MilliAnnotation: "250"})
	pod := pod()
	pod.Labels = map[string]string{names.LatencyLabel: names.LatencyHot}
	adj, _, err := p.CreateContainer(context.Background(), pod, c)
	if err != nil {
		t.Fatal(err)
	}
	if adj == nil || adj.GetLinux().GetResources().GetCpu().GetCpus() == "" {
		t.Fatal("hot create produced no cpuset")
	}
	if healthCode(p) != 200 {
		t.Fatal("healthz is not 200 after a clean hot create")
	}

	// Drift: the mounted reservation no longer covers the helper set.
	// The process does not exit; the next non-hot create still runs.
	if err := os.WriteFile(src.KubeletConfig, []byte(hotKubelet("\"0\"", "true")), 0o644); err != nil {
		t.Fatal(err)
	}
	_, _, err = p.CreateContainer(context.Background(), pod, ctr("ctr-drift", "1,5", nil, map[string]string{names.MilliAnnotation: "250"}))
	if err == nil || !strings.Contains(err.Error(), "reserved-set mismatch") {
		t.Fatalf("drift err = %v, want reserved-set mismatch", err)
	}
	if healthCode(p) != 200 {
		t.Fatal("a contract refusal failed liveness")
	}
	if _, _, err := p.CreateContainer(context.Background(), podWithoutHot(), ctr("ctr-ordinary", "1,5", nil, map[string]string{names.MilliAnnotation: "250"})); err != nil {
		t.Fatalf("non-hot create after drift: %v", err)
	}
	t.Log("drift refuses a new hot create while the plugin process stays up")
	t.Log("refusal: reserved-set mismatch")
}

func TestHotPodChecksOnlyContainersThatAskForIsolatedCPUs(t *testing.T) {
	p := installContract(t, hotSources(t))
	pod := pod()
	pod.Labels = map[string]string{names.LatencyLabel: names.LatencyHot}
	// CPUs 0 and 4 are not isolated; isolated: 1-3,5-7.
	create := func(cpus string, shares uint64) error {
		c := ctr("ctr-hot", cpus, nil, nil)
		c.Linux.Resources.Cpu.Shares = &api.OptionalUInt64{Value: shares}
		_, _, err := p.CreateContainer(context.Background(), pod, c)
		return err
	}
	// No CPU request (BestEffort shares 2), 500m and 1500m: the shared pool.
	for _, shares := range []uint64{2, 512, 1536} {
		if err := create("0,4", shares); err != nil {
			t.Fatalf("shared-pool container with cpu shares %d: %v", shares, err)
		}
	}
	// A whole-CPU request asks for isolated CPUs.
	for _, shares := range []uint64{1024, 2048} {
		if err := create("0,4", shares); err == nil || !strings.Contains(err.Error(), "exclusive CPU not isolated") {
			t.Fatalf("whole-CPU container with cpu shares %d on non-isolated CPUs: %v", shares, err)
		}
	}
	if err := create("1,5", 2048); err != nil {
		t.Fatalf("whole-CPU container on isolated CPUs: %v", err)
	}
}

func podWithoutHot() *api.PodSandbox {
	return pod()
}

func healthCode(p testPluginResult) int {
	rec := httptest.NewRecorder()
	p.m.Handler().ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "/healthz", nil))
	return rec.Code
}

func TestHotCreateRefusalsFromCreateContainer(t *testing.T) {
	cases := []struct {
		name string
		want string
		edit func(t *testing.T, src config.Sources)
	}{
		{
			name: "cpuCFSQuota disabled",
			want: "cpuCFSQuota disabled",
			edit: func(t *testing.T, src config.Sources) {
				if err := os.WriteFile(src.KubeletConfig, []byte(hotKubelet("\"0,4\"", "false")), 0o644); err != nil {
					t.Fatal(err)
				}
			},
		},
		{
			name: "NIC requested/effective affinity overlap",
			want: "NIC requested/effective affinity overlap",
			edit: func(t *testing.T, src config.Sources) {
				path := filepath.Join(src.ProcRoot, "irq/40/effective_affinity_list")
				if err := os.WriteFile(path, []byte("1\n"), 0o644); err != nil {
					t.Fatal(err)
				}
			},
		},
		{
			name: "exclusive CPU not isolated",
			want: "exclusive CPU not isolated",
			edit: func(t *testing.T, src config.Sources) {
				path := filepath.Join(src.SysRoot, "devices/system/cpu/isolated")
				if err := os.WriteFile(path, []byte("2,6\n"), 0o644); err != nil {
					t.Fatal(err)
				}
			},
		},
		{
			name: "offline shared CPUs",
			want: "offline shared CPUs",
			edit: func(t *testing.T, src config.Sources) {
				path := filepath.Join(src.SysRoot, "devices/system/cpu/online")
				if err := os.WriteFile(path, []byte("1-7\n"), 0o644); err != nil {
					t.Fatal(err)
				}
			},
		},
		{
			name: "isolcpus shared CPUs",
			want: "isolcpus shared CPUs",
			edit: func(t *testing.T, src config.Sources) {
				path := filepath.Join(src.SysRoot, "devices/system/cpu/isolated")
				if err := os.WriteFile(path, []byte("0-7\n"), 0o644); err != nil {
					t.Fatal(err)
				}
			},
		},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			src := hotSources(t)
			tc.edit(t, src)
			p := installContract(t, src)
			pod := pod()
			pod.Labels = map[string]string{names.LatencyLabel: names.LatencyHot}
			_, _, err := p.CreateContainer(context.Background(), pod, ctr("ctr-bad", "1,5", nil, map[string]string{names.MilliAnnotation: "250"}))
			if err == nil || !strings.Contains(err.Error(), tc.want) {
				t.Fatalf("err = %v, want %q", err, tc.want)
			}
			if healthCode(p) != 200 {
				t.Fatal("healthz is not 200")
			}
			t.Log("refusal:", tc.want)
		})
	}
}

func TestHotCreateWithoutAContractIsRefused(t *testing.T) {
	p := testPlugin(t, "0,4")
	pod := pod()
	pod.Labels = map[string]string{names.LatencyLabel: names.LatencyHot}
	_, _, err := p.CreateContainer(context.Background(), pod, ctr("ctr-hot", "1,5", nil, map[string]string{names.MilliAnnotation: "250"}))
	if err == nil || !strings.Contains(err.Error(), "node contract is not configured") {
		t.Fatalf("err = %v", err)
	}
	if _, _, err := p.CreateContainer(context.Background(), podWithoutHot(), ctr("ctr-ok", "1,5", nil, map[string]string{names.MilliAnnotation: "250"})); err != nil {
		t.Fatalf("non-hot: %v", err)
	}
}

// A shared CPU outside reservedSystemCPUs can also be handed out as another
// pod's exclusive CPU, so no pod gets it: not hot ones only.
func TestOptInRefusedWhenSharedIsOutsideReservedCpus(t *testing.T) {
	src := hotSources(t)
	if err := os.WriteFile(src.KubeletConfig, []byte(hotKubelet("\"0\"", "true")), 0o644); err != nil {
		t.Fatal(err)
	}
	withCheck := func(opts ...func(*config.File)) testPluginResult {
		p := testPlugin(t, "0,4", opts...)
		p.SetReservedCheck(func(shared cpuset.Set) error { return config.CheckReservedSet(src, shared) })
		return p
	}
	optIn := func() *api.Container {
		return ctr("ctr-1", "1,5", nil, map[string]string{names.MilliAnnotation: "250"})
	}
	p := withCheck()
	_, _, err := p.CreateContainer(context.Background(), podWithoutHot(), optIn())
	if err == nil || !strings.Contains(err.Error(), "reservedSystemCPUs") {
		t.Fatalf("err = %v, want a refusal naming reservedSystemCPUs", err)
	}
	if got := p.m.Counter("refused/reserved-set"); got != 1 {
		t.Errorf("refused/reserved-set = %d, want 1", got)
	}
	// A pod that did not opt in is not this plugin's to refuse.
	if _, _, err := p.CreateContainer(context.Background(), podWithoutHot(), ctr("ctr-2", "2", nil, nil)); err != nil {
		t.Fatalf("not opted in: %v", err)
	}
	// Warn mode lets it go on, as for hot creates.
	warn := withCheck(func(f *config.File) { f.HotContract = &config.HotContractFile{Mode: config.HotContractWarn} })
	if adj, _, err := warn.CreateContainer(context.Background(), podWithoutHot(), optIn()); err != nil || adj == nil {
		t.Fatalf("warn mode: (%v, %v)", adj, err)
	}
	// An unreadable NIC inventory must not hide the failed reserved set.
	if err := os.RemoveAll(filepath.Join(src.SysRoot, "class")); err != nil {
		t.Fatal(err)
	}
	if _, _, err := withCheck().CreateContainer(context.Background(), podWithoutHot(), optIn()); err == nil {
		t.Fatal("let through with no NIC inventory")
	}
	// No kubelet config mounted: the reserved set is unknown, not wrong.
	src.KubeletConfig = ""
	if _, _, err := withCheck().CreateContainer(context.Background(), podWithoutHot(), optIn()); err != nil {
		t.Fatalf("no kubelet config: %v", err)
	}
}

// NRI drops a plugin that overruns its request timeout and creates the
// container with none of its changes. A node check that is too slow is a
// refusal given in time, never a late answer.
func TestSlowNodeCheckRefusesBeforeTheRequestDeadline(t *testing.T) {
	release := make(chan struct{})
	defer close(release)
	for _, hot := range []bool{true, false} {
		p := testPlugin(t, "0,4")
		p.SetHostContract(func(_, _ cpuset.Set) error { <-release; return nil })
		p.SetReservedCheck(func(cpuset.Set) error { <-release; return nil })
		pd := pod()
		if hot {
			pd.Labels = map[string]string{names.LatencyLabel: names.LatencyHot}
		}
		ctx, cancel := context.WithTimeout(context.Background(), time.Second)
		done := make(chan error, 1)
		go func() {
			_, _, err := p.CreateContainer(ctx, pd, ctr("ctr-1", "1,5", nil, map[string]string{names.MilliAnnotation: "250"}))
			done <- err
		}()
		select {
		case err := <-done:
			if err == nil || !strings.Contains(err.Error(), "did not finish") {
				t.Errorf("hot=%v: err = %v, want a refusal", hot, err)
			}
		case <-ctx.Done():
			t.Fatalf("hot=%v: no answer before the request deadline", hot)
		}
		cancel()
	}
}

// A check stuck in a read cannot be cancelled: only a few may pile up, however
// many creates arrive, and the checks run again once those reads return.
func TestStuckNodeChecksAreBounded(t *testing.T) {
	for _, hot := range []bool{true, false} {
		release := make(chan struct{})
		var entered atomic.Int32
		check := func() error { entered.Add(1); <-release; return nil }
		p := testPlugin(t, "0,4")
		p.SetHostContract(func(_, _ cpuset.Set) error { return check() })
		p.SetReservedCheck(func(cpuset.Set) error { return check() })
		pd := pod()
		if hot {
			pd.Labels = map[string]string{names.LatencyLabel: names.LatencyHot}
		}
		create := func(budget time.Duration) error {
			ctx, cancel := context.WithTimeout(context.Background(), budget)
			defer cancel()
			_, _, err := p.CreateContainer(ctx, pd, ctr("ctr-1", "1,5", nil, map[string]string{names.MilliAnnotation: "250"}))
			return err
		}
		for range 3 * maxStuckChecks {
			if err := create(20 * time.Millisecond); err == nil || !strings.Contains(err.Error(), "did not finish") {
				t.Fatalf("hot=%v: err = %v, want a refusal", hot, err)
			}
		}
		if got := entered.Load(); got != maxStuckChecks {
			t.Errorf("hot=%v: %d checks running at once, want %d", hot, got, maxStuckChecks)
		}
		close(release)
		if err := create(5 * time.Second); err != nil {
			t.Errorf("hot=%v: after the reads returned: %v", hot, err)
		}
	}
}

// A request the runtime gave up on is not waited for.
func TestCancelledRequestDoesNotWaitForTheNodeCheck(t *testing.T) {
	release := make(chan struct{})
	defer close(release)
	p := testPlugin(t, "0,4")
	p.SetReservedCheck(func(cpuset.Set) error { <-release; return nil })
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	start := time.Now()
	_, _, err := p.CreateContainer(ctx, podWithoutHot(), ctr("ctr-1", "1,5", nil, map[string]string{names.MilliAnnotation: "250"}))
	if err == nil {
		t.Fatal("a cancelled create with an unfinished check was let through")
	}
	if waited := time.Since(start); waited > defaultCheckBudget/2 {
		t.Errorf("waited %v for a cancelled request", waited)
	}
}

// Only a container that asks for the hugepages grant has its pod cgroup read:
// every other create on the node does no such I/O. A FIFO blocks any reader.
func TestCreateReadsThePodCgroupOnlyForHugepages(t *testing.T) {
	root := t.TempDir()
	dir := filepath.Join(root, "kubepods", "pod1")
	if err := os.MkdirAll(dir, 0o755); err != nil {
		t.Fatal(err)
	}
	fifo := filepath.Join(dir, "hugetlb.2MB.max")
	if err := syscall.Mkfifo(fifo, 0o600); err != nil {
		t.Fatal(err)
	}
	// Unblocks a reader that did open it, so a failure leaks nothing.
	defer func() {
		if f, err := os.OpenFile(fifo, os.O_WRONLY|syscall.O_NONBLOCK, 0); err == nil {
			_ = f.Close()
		}
	}()
	p := testPlugin(t, "0,4")
	p.cfg.CgroupRoot = root
	pd := pod()
	pd.Linux = &api.LinuxPodSandbox{CgroupParent: "/kubepods/pod1"}
	done := make(chan error, 1)
	go func() {
		_, _, err := p.CreateContainer(context.Background(), pd, ctr("ctr-1", "1,5", nil, nil))
		done <- err
	}()
	select {
	case err := <-done:
		if err != nil {
			t.Fatal(err)
		}
	case <-time.After(2 * time.Second):
		t.Fatal("a container that asked for nothing read its pod cgroup")
	}
}

// A slow check is a failed check: warn mode lets the create go on and counts
// it, and a request with no deadline is bounded by the default budget.
func TestSlowNodeCheckInWarnModeAndWithoutADeadline(t *testing.T) {
	release := make(chan struct{})
	defer close(release)
	optIn := func(p testPluginResult) error {
		_, _, err := p.CreateContainer(context.Background(), podWithoutHot(), ctr("ctr-1", "1,5", nil, map[string]string{names.MilliAnnotation: "250"}))
		return err
	}
	stuck := func(opts ...func(*config.File)) testPluginResult {
		p := testPlugin(t, "0,4", opts...)
		p.SetReservedCheck(func(cpuset.Set) error { <-release; return nil })
		return p
	}
	p := stuck()
	if err := optIn(p); err == nil || p.m.Counter("refused/reserved-set") != 1 {
		t.Errorf("enforce: err = %v, refused = %d", err, p.m.Counter("refused/reserved-set"))
	}
	p = stuck(func(f *config.File) { f.HotContract = &config.HotContractFile{Mode: config.HotContractWarn} })
	if err := optIn(p); err != nil || p.m.Counter("warned/reserved-set") != 1 {
		t.Errorf("warn: err = %v, warned = %d", err, p.m.Counter("warned/reserved-set"))
	}
}
