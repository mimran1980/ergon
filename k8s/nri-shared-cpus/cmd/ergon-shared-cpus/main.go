// SPDX-License-Identifier: Apache-2.0

// Command ergon-shared-cpus is one daemon with two faces:
//
//   - a containerd NRI plugin that widens an opted-in container's cpuset with
//     the node's shared housekeeping CPUs, sets the CPU env and injects the
//     start-affinity hook;
//   - the kubelet device plugins for ergon.io/shared-millicpus and
//     ergon.io/shared-burst-cpus.
//
// A Guaranteed container asks cpu: N (N isolated CPUs from the kubelet's
// static CPU manager) and ergon.io/shared-millicpus: M (ceil(M/1000) shared
// CPUs), and optionally ergon.io/shared-burst-cpus: B (B shared CPUs, with
// the node reserving only M). Every thread starts on the shared CPUs; only
// threads the app pins go to the isolated ones.
package main

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"flag"
	"fmt"
	"log/slog"
	"net/http"
	"os"
	"os/signal"
	"path/filepath"
	"runtime"
	"strings"
	"syscall"
	"time"

	"github.com/containerd/nri/pkg/stub"
	"golang.org/x/sys/unix"

	"github.com/mimran1980/ergon/k8s/nri-shared-cpus/internal/config"
	"github.com/mimran1980/ergon/k8s/nri-shared-cpus/internal/cpuset"
	"github.com/mimran1980/ergon/k8s/nri-shared-cpus/internal/deviceplugin"
	"github.com/mimran1980/ergon/k8s/nri-shared-cpus/internal/events"
	"github.com/mimran1980/ergon/k8s/nri-shared-cpus/internal/metrics"
	"github.com/mimran1980/ergon/k8s/nri-shared-cpus/internal/names"
	"github.com/mimran1980/ergon/k8s/nri-shared-cpus/internal/nriplugin"
)

// version and gitDescribe are set with -ldflags at build time.
var (
	version     = "dev"
	gitDescribe = ""
	// nriModuleVersion is the containerd/nri module version this binary was
	// built against. Changing it is a contract change; see the README.
	nriModuleVersion = "v0.12.3"
)

func main() {
	configPath := flag.String("config", "/etc/ergon-shared-cpus/config.yaml", "config file")
	showVersion := flag.Bool("version", false, "print the version and exit")
	kubeletConfig := flag.String("kubelet-config", "", "read-only final kubelet configuration; empty refuses hot creates")
	hostSys := flag.String("host-sys", "/sys", "sysfs root for the node contract")
	hostProc := flag.String("host-proc", "/proc", "proc root for the node contract")
	kubeletConfigDir := flag.String("kubelet-config-dir", "", "optional kubelet --config-dir; its *.conf drop-ins are merged over --kubelet-config as the kubelet merges them")
	kubeletConfigZ := flag.String("kubelet-configz", "", "optional effective kubelet /configz document")
	kubeletConfigHostPath := flag.String("kubelet-config-host-path", "", "where the node has the mounted --kubelet-config; lets the node contract tell whether it is the file the running kubelet's --config names")
	kubeletConfigDirHostPath := flag.String("kubelet-config-dir-host-path", "", "where the node has the mounted --kubelet-config-dir")
	kubeletOverrides := flag.String("kubelet-overrides", "", "optional kubelet argv file or directory of argv files; a checked flag that differs from the merged config is refused, not merged")
	postEvents := flag.Bool("events", false, "post a Warning Event on a pod whose hot create the node contract refused (needs a service account token and events create RBAC; failure to post is logged only)")
	flag.Parse()
	log := slog.New(slog.NewJSONHandler(os.Stderr, &slog.HandlerOptions{Level: slog.LevelInfo}))
	if *showVersion {
		fmt.Printf("ergon-shared-cpus %s %s nri=%s\n", version, gitDescribe, nriModuleVersion)
		return
	}
	sources := config.Sources{
		SysRoot:          *hostSys,
		ProcRoot:         *hostProc,
		KubeletConfig:    *kubeletConfig,
		KubeletConfigDir: *kubeletConfigDir,
		ConfigZ:          *kubeletConfigZ,
		Overrides:        *kubeletOverrides,

		KubeletConfigHostPath:    *kubeletConfigHostPath,
		KubeletConfigDirHostPath: *kubeletConfigDirHostPath,
	}
	if err := run(*configPath, os.Getenv("NODE_NAME"), config.InClusterNodeLabels, sources, *postEvents, log); err != nil {
		log.Error("exit", "error", err.Error())
		os.Exit(1)
	}
}

func run(configPath, nodeName string, nodes func(context.Context, string) (map[string]string, error), sources config.Sources, postEvents bool, log *slog.Logger) error {
	cfg, err := loadConfig(configPath, nodeName, nodes)
	if err != nil {
		return err
	}
	warnings, err := config.CheckHost(cfg, "/sys", "/sys/fs/cgroup", kernelRelease())
	if err != nil {
		return err
	}
	for _, w := range warnings {
		log.Warn("config warning", "warning", w)
	}
	// The device grants need the node's PHC and PM QoS nodes and the arch.
	// Fail closed: a plugin that cannot see the host's /dev must not pretend it
	// can grant a device (the numbers would be 0,0 and the open would fail).
	if err := config.DiscoverHostDevices(cfg, runtime.GOARCH); err != nil {
		return err
	}
	log.Info("host devices", "devRoot", cfg.DevRoot, "ptp", cfg.HostPtp,
		"cpu_dma_latency", cfg.HostCpuDmaLatency, "goarch", cfg.GOARCH)
	// The numa.ergon.io grant is chosen from the node's NUMA nodes. Without
	// this the list stays empty and every such request is answered with
	// nothing bound, in silence.
	if err := config.DiscoverHostNuma(cfg, "/sys"); err != nil {
		return err
	}
	log.Info("host numa", "nodes", cfg.NodeNumaNodes, "nicNode", cfg.NicNumaNode)

	if err := installHook(cfg.HookPath, log); err != nil {
		return err
	}
	pinSelfToShared(cfg, log)

	// The topology covers every online CPU, not just the shared ones: the
	// plugin groups a container's exclusive CPUs by core too, and a map built
	// from shared alone has no entry for any of them. Cores then calls each
	// exclusive CPU a physical core of its own, so two threads of one core
	// look like two cores and an app can put two "separate" hot cores on one.
	onlineData, err := os.ReadFile("/sys/devices/system/cpu/online")
	if err != nil {
		return fmt.Errorf("core topology: %w", err)
	}
	online, err := cpuset.Parse(strings.TrimSpace(string(onlineData)))
	if err != nil {
		return fmt.Errorf("core topology: /sys/devices/system/cpu/online %q: %w", onlineData, err)
	}
	siblings, err := cpuset.ReadSiblings("/sys", online)
	if err != nil {
		return fmt.Errorf("core topology: %w", err)
	}
	m := metrics.New()
	p := nriplugin.New(cfg, siblings, log, m)
	if rec := newEventRecorder(postEvents, nodeName, log); rec != nil {
		defer rec.Close()
		p.SetNotifier(rec)
	}
	// Hot creates re-read the mounted facts. A failure is logged and remembered
	// on the contract gauge. It is not a process exit and not a liveness failure:
	// restarting the plugin would drop the NRI connection that reconciles
	// cpusets of containers that are already running.
	p.SetHostContract(func(shared, exclusive cpuset.Set) error {
		return config.CheckContract(sources, shared, exclusive)
	})
	p.SetReservedCheck(func(shared cpuset.Set) error {
		return config.CheckReservedSet(sources, shared)
	})
	if err := config.CheckContract(sources, cfg.Shared, cpuset.Set{}); err != nil {
		log.Warn("node contract", "error", err.Error())
		m.SetContractOK(false)
	} else {
		m.SetContractOK(true)
	}
	dp := deviceplugin.New(cfg.Capacity(), log)
	// Readiness and device health follow the two connections: the kubelet
	// registration opens /readyz's registered half and keeps it open across
	// re-serves; each NRI connection opens the connected half and marks the
	// devices healthy again.
	dp.OnRegistered(func() { m.SetRegistered(true) })
	// The burst resource is a carrier for the burst number (the kubelet
	// forces request == limit on it). The node advertises 256 IDs for each
	// shared CPU: a container with burst N takes N of them, and the NRI
	// plugin bounds N by the shared CPUs. Its health follows the same NRI
	// connection.
	burst := deviceplugin.NewBurst(cfg.BurstCapacity(), log)
	p.OnConnected(func() { dp.SetHealthy(true); burst.SetHealthy(true) })
	dp.SetHealthy(false)
	burst.SetHealthy(false)

	ctx, cancel := signal.NotifyContext(context.Background(), syscall.SIGINT, syscall.SIGTERM)
	defer cancel()

	go serveHTTP(ctx, cfg.MetricsAddress, m, log)
	return runNRI(ctx, cfg, p, dp, burst, m, log)
}

// loadConfig reads one file. A profiles file selects exactly one named
// configuration from a single Node GET. Legacy files ignore the node.
func loadConfig(path, nodeName string, nodes func(context.Context, string) (map[string]string, error)) (*config.Config, error) {
	data, err := os.ReadFile(path)
	if err != nil {
		return nil, fmt.Errorf("config: %w", err)
	}
	return config.SelectFromGetter(context.Background(), data, nodeName, nodes)
}

// runNRI connects to the NRI socket, reconnects on a drop and serves the
// device plugin for as long as the process lives. Device health follows the
// NRI connection: while it is down the kubelet allocates nothing.
func runNRI(ctx context.Context, cfg *config.Config, p *nriplugin.Plugin, dp, burst *deviceplugin.Plugin, m *metrics.Metrics, log *slog.Logger) error {
	stop, err := dp.Serve(ctx, names.Resource)
	if err != nil {
		return fmt.Errorf("device plugin: %w", err)
	}
	defer stop()
	go dp.WatchSocket(ctx, names.Resource)
	stopBurst, err := burst.Serve(ctx, names.ResourceBurst)
	if err != nil {
		return fmt.Errorf("burst device plugin: %w", err)
	}
	defer stopBurst()
	go burst.WatchSocket(ctx, names.ResourceBurst)

	s, err := stub.New(p,
		stub.WithPluginName(names.PluginName),
		stub.WithPluginIdx(names.PluginIdx),
		stub.WithOnClose(func() {
			m.SetNRIConnected(false)
			dp.SetHealthy(false)
			burst.SetHealthy(false)
			log.Warn("nri disconnected")
		}),
	)
	if err != nil {
		return fmt.Errorf("nri stub: %w", err)
	}
	p.SetResender(s.UpdateContainers)
	p.SetRuntimeNRIVersion(s.RuntimeNRIVersion)

	for {
		if err := ctx.Err(); err != nil {
			return nil
		}
		if err := s.Run(ctx); err != nil && !errors.Is(err, context.Canceled) {
			log.Error("nri run", "error", err.Error())
		}
		m.SetNRIConnected(false)
		dp.SetHealthy(false)
		burst.SetHealthy(false)
		select {
		case <-ctx.Done():
			return nil
		case <-time.After(time.Second):
		}
		log.Info("nri reconnecting")
	}
}

func serveHTTP(ctx context.Context, addr string, m *metrics.Metrics, log *slog.Logger) {
	srv := &http.Server{Addr: addr, Handler: m.Handler()}
	go func() {
		<-ctx.Done()
		_ = srv.Close()
	}()
	log.Info("metrics listening", "address", addr)
	if err := srv.ListenAndServe(); err != nil && !errors.Is(err, http.ErrServerClosed) {
		log.Error("metrics server", "error", err.Error())
	}
}

// installHook writes the ergon-cpus binary to hookPath atomically and logs
// its SHA-256. runc execs it as root on every opted-in create.
func installHook(hookPath string, log *slog.Logger) error {
	self, err := os.Executable()
	if err != nil {
		return fmt.Errorf("find own binary: %w", err)
	}
	src := filepath.Join(filepath.Dir(self), "ergon-cpus")
	if filepath.Base(self) == "ergon-cpus" {
		src = self
	}
	data, err := os.ReadFile(src)
	if err != nil {
		return fmt.Errorf("read hook binary %s: %w", src, err)
	}
	if err := os.MkdirAll(filepath.Dir(hookPath), 0o755); err != nil {
		return fmt.Errorf("hook dir: %w", err)
	}
	tmp := hookPath + ".tmp"
	if err := os.WriteFile(tmp, data, 0o755); err != nil {
		return fmt.Errorf("write hook: %w", err)
	}
	if f, err := os.Open(tmp); err == nil {
		_ = f.Sync()
		_ = f.Close()
	}
	if err := os.Rename(tmp, hookPath); err != nil {
		return fmt.Errorf("install hook: %w", err)
	}
	sum := sha256.Sum256(data)
	log.Info("hook installed", "path", hookPath, "sha256", hex.EncodeToString(sum[:]), "bytes", len(data))
	return nil
}

// pinSelfToShared keeps our own threads off the exclusive CPUs. If the shared
// set is outside our cpuset (a misconfigured pod) we only log it.
func pinSelfToShared(cfg *config.Config, log *slog.Logger) {
	var mask unix.CPUSet
	for _, c := range cfg.Shared.Slice() {
		if c >= 1024 {
			log.Warn("shared CPU is outside cpu_set_t", "cpu", c)
			return
		}
		mask.Set(c)
	}
	if err := unix.SchedSetaffinity(0, &mask); err != nil {
		log.Warn("cannot pin to the shared CPUs", "shared", cfg.Shared.List(), "error", err.Error())
		return
	}
	log.Info("pinned to the shared CPUs", "shared", cfg.Shared.List())
}

func kernelRelease() string {
	var uts unix.Utsname
	if err := unix.Uname(&uts); err != nil {
		return ""
	}
	var b strings.Builder
	for _, c := range uts.Release {
		if c == 0 {
			break
		}
		b.WriteByte(byte(c))
	}
	return b.String()
}

// newEventRecorder returns the pod-Event recorder, or nil when events are off
// or the pod has no service account to post with. Events are best effort: a
// missing token is logged, never a start-up failure.
func newEventRecorder(enabled bool, node string, log *slog.Logger) *events.Recorder {
	if !enabled {
		return nil
	}
	poster, err := events.NewInCluster(node)
	if err != nil {
		log.Warn("pod events are off", "error", err.Error())
		return nil
	}
	return events.NewRecorder(poster, log)
}
