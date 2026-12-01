// SPDX-License-Identifier: Apache-2.0

package config

import (
	"os/exec"
	"strings"
	"testing"
)

func TestChartHotContractModeReachesTheConfig(t *testing.T) {
	chart := chartRoot(t)
	cfg, _ := configFrom(t, helmOut(t, "template", "t", chart))
	if cfg.HotContractMode != HotContractEnforce {
		t.Fatalf("default mode = %q, want enforce", cfg.HotContractMode)
	}
	cfg, _ = configFrom(t, helmOut(t, "template", "t", chart, "--set", "config.hotContract.mode=warn"))
	if cfg.HotContractMode != HotContractWarn {
		t.Fatalf("mode = %q, want warn", cfg.HotContractMode)
	}
}

func TestChartHotContractModeInAProfile(t *testing.T) {
	chart := chartRoot(t)
	out := helmOut(t, "template", "t", chart,
		"--set", "config.nodeProfileLabel=ergon.io/node-profile",
		"--set-string", "config.profiles.a.sharedCpus=0",
		"--set", "config.profiles.a.hotContract.mode=warn")
	cfg, err := Resolve([]byte(configYAML(t, out)), "a")
	if err != nil {
		t.Fatal(err)
	}
	if cfg.HotContractMode != HotContractWarn {
		t.Fatalf("profile mode = %q, want warn", cfg.HotContractMode)
	}
}

func TestChartRefusesAnUnknownMode(t *testing.T) {
	cmd := exec.Command(helmBin(t), "template", "t", chartRoot(t), "--set", "config.hotContract.mode=loud")
	out, err := cmd.CombinedOutput()
	if err == nil || !strings.Contains(string(out), "mode") {
		t.Fatalf("helm accepted mode=loud: %v\n%s", err, out)
	}
}

func helmCmd(t *testing.T, args ...string) *exec.Cmd {
	t.Helper()
	return exec.Command(helmBin(t), args...)
}
