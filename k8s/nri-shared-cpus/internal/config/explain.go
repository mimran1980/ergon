// SPDX-License-Identifier: Apache-2.0

package config

import (
	"flag"
	"fmt"
	"io"
	"strings"

	"github.com/mimran1980/ergon/k8s/nri-shared-cpus/internal/cpuset"
)

// RunExplain is `ergon-cpus explain`: it runs every hot-node check against the
// node it runs on, with the same code the plugin runs on a hot create, and
// prints PASS, FAIL or SKIP for each with what it observed, what it expected
// and the fix. It needs no pod. The exit code is 0 when no check failed, 1
// when one did (or a source could not be read), and 2 for a usage error.
func RunExplain(args []string, stdout, stderr io.Writer) int {
	fs := flag.NewFlagSet("ergon-cpus explain", flag.ContinueOnError)
	fs.SetOutput(stderr)
	configPath := fs.String("config", "", "the plugin's config file; its sharedCpus is the shared CPU list")
	sharedText := fs.String("shared", "", "the shared CPU list (instead of --config)")
	exclusiveText := fs.String("exclusive", "", "a container's exclusive CPU list; without it that check is skipped")
	var src Sources
	fs.StringVar(&src.KubeletConfig, "kubelet-config", "", "read-only final kubelet configuration")
	fs.StringVar(&src.KubeletConfigDir, "kubelet-config-dir", "", "optional kubelet --config-dir")
	fs.StringVar(&src.ConfigZ, "kubelet-configz", "", "optional effective kubelet /configz document")
	fs.StringVar(&src.Overrides, "kubelet-overrides", "", "optional kubelet argv file or directory")
	fs.StringVar(&src.KubeletConfigHostPath, "kubelet-config-host-path", "", "where the node has --kubelet-config (the path in the kubelet's --config)")
	fs.StringVar(&src.KubeletConfigDirHostPath, "kubelet-config-dir-host-path", "", "where the node has --kubelet-config-dir")
	fs.StringVar(&src.SysRoot, "host-sys", "/sys", "sysfs root")
	fs.StringVar(&src.ProcRoot, "host-proc", "/proc", "proc root")
	if err := fs.Parse(args); err != nil {
		return 2
	}
	if fs.NArg() > 0 {
		fmt.Fprintf(stderr, "ergon-cpus explain: unexpected argument %q\n", fs.Arg(0))
		return 2
	}
	shared, err := explainShared(*configPath, *sharedText)
	if err != nil {
		fmt.Fprintf(stderr, "ergon-cpus explain: %v\n", err)
		return 2
	}
	exclusive := cpuset.Set{}
	if *exclusiveText != "" {
		if exclusive, err = cpuset.Parse(*exclusiveText); err != nil {
			fmt.Fprintf(stderr, "ergon-cpus explain: --exclusive: %v\n", err)
			return 2
		}
	}
	checks, err := RunContract(src, shared, exclusive)
	if err != nil {
		fmt.Fprintf(stderr, "ergon-cpus explain: %v\n", err)
		return 1
	}
	return writeChecks(stdout, shared, exclusive, checks)
}

func explainShared(configPath, sharedText string) (cpuset.Set, error) {
	switch {
	case configPath != "" && sharedText != "":
		return cpuset.Set{}, fmt.Errorf("use --shared or --config, not both")
	case sharedText != "":
		s, err := cpuset.Parse(sharedText)
		if err != nil {
			return cpuset.Set{}, fmt.Errorf("--shared: %w", err)
		}
		return s, nil
	case configPath != "":
		c, err := Load(configPath)
		if err != nil {
			return cpuset.Set{}, fmt.Errorf("--config: %w (a profiles file picks its list per node: use --shared)", err)
		}
		return c.Shared, nil
	}
	return cpuset.Set{}, fmt.Errorf("give the shared CPU list: --shared LIST, or --config FILE")
}

// writeChecks prints the list and returns the exit code.
func writeChecks(w io.Writer, shared, exclusive cpuset.Set, checks []Check) int {
	fmt.Fprintf(w, "hot-node contract: shared %s, exclusive %s\n", shared, orNone(exclusive))
	failed := 0
	for _, c := range checks {
		fmt.Fprintf(w, "%s %s\n", c.Status, c.Name)
		fmt.Fprintf(w, "     observed: %s\n", c.Observed)
		fmt.Fprintf(w, "     expected: %s\n", c.Expected)
		if c.Fix != "" {
			fmt.Fprintf(w, "     fix:      %s\n", c.Fix)
		}
		if c.Status == Fail {
			failed++
			if c.Detail != "" && c.Detail != c.Observed {
				fmt.Fprintf(w, "     detail:   %s\n", strings.ReplaceAll(c.Detail, "; ", "\n               "))
			}
		}
	}
	fmt.Fprintf(w, "%d of %d checks failed\n", failed, len(checks))
	if failed > 0 {
		return 1
	}
	return 0
}
