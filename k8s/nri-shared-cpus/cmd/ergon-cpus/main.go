// SPDX-License-Identifier: Apache-2.0

// Command ergon-cpus is the small tool the DaemonSet installs on the node and
// app images carry as an entrypoint.
//
//	ergon-cpus hook --shared S          the OCI createRuntime hook
//	ergon-cpus hook --isolated E --partition-child P   build the isolated child
//	ergon-cpus hook --isolated E --release-child P     take it down (poststop)
//	ergon-cpus [--env NAME=SPEC]... [--affinity shared|keep] [--ready-addr A] -- cmd [args...]
//	ergon-cpus show                     print the container's CPU plan
//	ergon-cpus ready --addr A           serve the placement readiness probe
//	ergon-cpus explain --shared S ...   run every hot-node check on this node
//
// An app never writes a real CPU number: it pins its hot threads by index into
// ERGON_ISOLATED_CPUS and leaves every helper on the shared CPUs. This tool
// turns index specs into real numbers for programs that want them (the Aeron
// media driver, Java affinity libraries).
package main

import (
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"strings"

	"github.com/mimran1980/ergon/k8s/nri-shared-cpus/internal/config"
	"github.com/mimran1980/ergon/k8s/nri-shared-cpus/internal/cpuset"
	"github.com/mimran1980/ergon/k8s/nri-shared-cpus/internal/hook"
	"github.com/mimran1980/ergon/k8s/nri-shared-cpus/internal/wrap"
)

// version is set with -ldflags at build time.
var version = "dev"

// init locks the main goroutine to its OS thread: execve keeps the affinity
// mask of the calling thread, so the whole wrapper must stay on one thread.
func init() { runtime.LockOSThread() }

func main() {
	os.Exit(run(os.Args[1:], os.Environ(), os.Stdin, os.Stdout, os.Stderr))
}

func run(args, env []string, stdin *os.File, stdout, stderr *os.File) int {
	if len(args) == 0 {
		usage(stderr)
		return 2
	}
	switch args[0] {
	case "hook":
		return runHook(args[1:], stdin, stderr)
	case "show":
		return runShow(env, stdout, stderr)
	case "ready":
		return runReady(args[1:], env, stderr)
	case "explain":
		return config.RunExplain(args[1:], stdout, stderr)
	case "version", "--version":
		fmt.Fprintf(stdout, "ergon-cpus %s\n", version)
		return 0
	case "help", "-h", "--help":
		usage(stdout)
		return 0
	case "--":
		return runWrap(args[1:], env, stderr)
	default:
		if strings.HasPrefix(args[0], "-") {
			return runWrap(args, env, stderr)
		}
		fmt.Fprintf(stderr, "ergon-cpus: unknown command %q\n", args[0])
		usage(stderr)
		return 2
	}
}

func usage(w *os.File) {
	fmt.Fprint(w, `ergon-cpus: pin by index, run helpers on the shared CPUs

  ergon-cpus hook --shared S                    OCI createRuntime hook (on the node)
  ergon-cpus hook --isolated E --partition-child P   build the isolated child cgroup
  ergon-cpus hook --isolated E --release-child P     take it back down (poststop)
  ergon-cpus show                               print the container's CPU plan as JSON
  ergon-cpus ready --addr HOST:PORT             serve the placement readiness probe
  ergon-cpus explain --shared LIST [--exclusive LIST] [--kubelet-config F] [--host-sys D] [--host-proc D]
                                                run every hot-node check on this node: PASS, FAIL or SKIP
                                                with observed, expected and fix; exit 1 on a failure
  ergon-cpus [--env NAME=SPEC]... [--affinity shared|keep] [--ready-addr HOST:PORT] -- cmd [args...]

--ready-addr starts "ergon-cpus ready" beside the command: an httpGet
readiness probe on it gets 200 while cpuset.cpus.effective holds the
isolated and shared CPUs, and 503 with the reason when it does not (a
kubelet restart while the plugin is down shrinks it to the isolated CPUs).

SPEC values for --env:
  isolated:<i>    the CPU at index i (from 0) of ERGON_ISOLATED_CPUS, not CPU i
  shared:<i>      the CPU at index i (from 0) of ERGON_SHARED_CPUS
  core:<j>        the first CPU of core group j
  core:<j>:<t>    CPU t of core group j
  isolated        the whole isolated list
  shared          the whole shared list

Example (Aeron media driver, Graviton, cpu: 2):
  ergon-cpus --env AERON_SENDER_CPU_AFFINITY=isolated:0 \
             --env AERON_RECEIVER_CPU_AFFINITY=isolated:1 -- media_driver
`)
}

func runHook(args []string, stdin *os.File, stderr *os.File) int {
	shared, part, err := hook.ParseArgs(args)
	if err != nil {
		fmt.Fprintln(stderr, err)
		return 2
	}
	if err := hook.Run(stdin, stderr, shared, part); err != nil {
		fmt.Fprintln(stderr, err)
		return 1
	}
	return 0
}

// affinityRule is the guarantee the createRuntime hook actually gives.
// It is not a promise about threads the program creates afterwards.
const affinityRule = "The hook pins threads that exist at create onto the shared CPUs. A later thread inherits its creator's mask. A helper created by a pinned hot thread inherits the hot mask. The application can change affinity."

func runShow(env []string, stdout, stderr *os.File) int {
	out, err := buildShow(env, wrap.CgroupCPUs)
	if err != nil {
		fmt.Fprintf(stderr, "ergon-cpus show: %v\n", err)
		return 1
	}
	enc := json.NewEncoder(stdout)
	enc.SetIndent("", "  ")
	if err := enc.Encode(out); err != nil {
		fmt.Fprintf(stderr, "ergon-cpus show: %v\n", err)
		return 1
	}
	return 0
}

func buildShow(env []string, cgroupCPUs string) (map[string]any, error) {
	plan, err := wrap.FromEnv(env, cgroupCPUs, "/sys")
	if err != nil {
		return nil, err
	}
	self, err := wrap.SelfAffinity()
	if err != nil {
		return nil, fmt.Errorf("own affinity: %w", err)
	}
	out := map[string]any{
		"isolated":              plan.Isolated.List(),
		"shared":                plan.Shared.List(),
		"isolated_cores":        cpuset.FormatCores(plan.Cores),
		"shared_millicpus":      plan.Milli,
		"cpuset_cpus_effective": plan.Allowed.String(),
		"own_affinity":          self.List(),
		"cpu_max":               readCPUMax(cgroupCPUs),
		"threads":               threadAllowed(),
		"affinity_rule":         affinityRule,
		"config_identity":       fmt.Sprintf("isolated=%s shared=%s milli=%d", plan.Isolated.List(), plan.Shared.List(), plan.Milli),
	}
	if plan.Burst > 0 {
		out["shared_burst_cpus"] = plan.Burst
	}
	return out, nil
}

func readCPUMax(cgroupCPUs string) string {
	b, err := os.ReadFile(filepath.Join(filepath.Dir(cgroupCPUs), "cpu.max"))
	if err != nil {
		return "unreadable"
	}
	return strings.TrimSpace(string(b))
}

func threadAllowed() []map[string]string {
	const dir = "/proc/self/task"
	entries, err := os.ReadDir(dir)
	if err != nil {
		return []map[string]string{{"tid": "unreadable", "cpus_allowed": "unreadable"}}
	}
	out := make([]map[string]string, 0, len(entries))
	for _, e := range entries {
		allowed := "unreadable"
		b, err := os.ReadFile(filepath.Join(dir, e.Name(), "status"))
		if err == nil {
			for _, line := range strings.Split(string(b), "\n") {
				if strings.HasPrefix(line, "Cpus_allowed_list:") {
					allowed = strings.TrimSpace(strings.TrimPrefix(line, "Cpus_allowed_list:"))
					break
				}
			}
		}
		out = append(out, map[string]string{"tid": e.Name(), "cpus_allowed": allowed})
	}
	return out
}

func runWrap(args []string, env []string, stderr *os.File) int {
	var bindings []wrap.EnvBinding
	affinity, readyAddr := "shared", ""
	for i := 0; i < len(args); i++ {
		a := args[i]
		switch {
		case a == "--":
			return execRest(args[i+1:], env, bindings, affinity, readyAddr, stderr)
		case a == "--ready-addr":
			if i+1 >= len(args) || args[i+1] == "" {
				fmt.Fprintln(stderr, "ergon-cpus: --ready-addr needs HOST:PORT")
				return 2
			}
			readyAddr = args[i+1]
			i++
		case a == "--env":
			if i+1 >= len(args) {
				fmt.Fprintln(stderr, "ergon-cpus: --env needs NAME=SPEC")
				return 2
			}
			name, spec, ok := strings.Cut(args[i+1], "=")
			if !ok || name == "" {
				fmt.Fprintf(stderr, "ergon-cpus: --env %q is not NAME=SPEC\n", args[i+1])
				return 2
			}
			bindings = append(bindings, wrap.EnvBinding{Name: name, Spec: spec})
			i++
		case a == "--affinity":
			if i+1 >= len(args) {
				fmt.Fprintln(stderr, "ergon-cpus: --affinity needs shared or keep")
				return 2
			}
			affinity = args[i+1]
			if affinity != "shared" && affinity != "keep" {
				fmt.Fprintf(stderr, "ergon-cpus: --affinity %q must be shared or keep\n", affinity)
				return 2
			}
			i++
		case a == "--version":
			fmt.Printf("ergon-cpus %s\n", version)
			return 0
		default:
			fmt.Fprintf(stderr, "ergon-cpus: unknown argument %q (put the command after --)\n", a)
			return 2
		}
	}
	fmt.Fprintln(stderr, "ergon-cpus: no command after --")
	return 2
}

func execRest(argv, env []string, bindings []wrap.EnvBinding, affinity, readyAddr string, stderr *os.File) int {
	if len(argv) == 0 {
		fmt.Fprintln(stderr, "ergon-cpus: no command after --")
		return 2
	}
	plan, err := wrap.FromEnv(env, wrap.CgroupCPUs, "/sys")
	if err != nil {
		fmt.Fprintf(stderr, "ergon-cpus: %v\n", err)
		return 1
	}
	assigns, err := plan.Translate(env, bindings)
	if err != nil {
		fmt.Fprintf(stderr, "ergon-cpus: %v\n", err)
		return 1
	}
	// init() already locked this goroutine to its OS thread.
	var keep cpuset.Set
	if readyAddr != "" && affinity == "keep" {
		if keep, err = wrap.SelfAffinity(); err != nil {
			fmt.Fprintf(stderr, "ergon-cpus: own affinity: %v\n", err)
			return 1
		}
	}
	if affinity == "shared" || readyAddr != "" {
		if err := wrap.PinSelf(plan.Shared); err != nil {
			fmt.Fprintf(stderr, "ergon-cpus: start on the shared CPUs %s: %v\n", plan.Shared.List(), err)
			return 1
		}
	}
	if readyAddr != "" {
		// The probe child starts from this thread, so it runs on the shared
		// CPUs whatever --affinity says about the command.
		if err := startReady(readyAddr, env); err != nil {
			fmt.Fprintf(stderr, "ergon-cpus: %v\n", err)
			return 1
		}
		if affinity == "keep" {
			if err := wrap.PinSelf(keep); err != nil {
				fmt.Fprintf(stderr, "ergon-cpus: restore own affinity %s: %v\n", keep.List(), err)
				return 1
			}
		}
	}
	newEnv := mergeEnv(env, assigns)
	if err := wrap.Exec(argv, newEnv); err != nil {
		fmt.Fprintf(stderr, "ergon-cpus: %v\n", err)
		return 1
	}
	return 0
}

func mergeEnv(env, assigns []string) []string {
	replaced := map[string]string{}
	for _, a := range assigns {
		k, v, _ := strings.Cut(a, "=")
		replaced[k] = v
	}
	out := make([]string, 0, len(env)+len(assigns))
	seen := map[string]bool{}
	for _, e := range env {
		k, _, ok := strings.Cut(e, "=")
		if !ok {
			continue
		}
		if v, hit := replaced[k]; hit {
			out = append(out, k+"="+v)
			seen[k] = true
			continue
		}
		out = append(out, e)
	}
	for _, a := range assigns {
		k, _, _ := strings.Cut(a, "=")
		if !seen[k] {
			out = append(out, a)
		}
	}
	return out
}
