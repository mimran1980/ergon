// SPDX-License-Identifier: Apache-2.0

package config

import (
	"strings"
	"testing"
)

func TestHotContractModeDefaultsToEnforce(t *testing.T) {
	c, err := Parse([]byte("sharedCpus: \"0\"\nnamespaces: [trading]\n"))
	if err != nil {
		t.Fatal(err)
	}
	if c.HotContractMode != HotContractEnforce {
		t.Fatalf("mode = %q, want %q: the default must never be warn", c.HotContractMode, HotContractEnforce)
	}
}

func TestHotContractModeAcceptsEnforceAndWarn(t *testing.T) {
	for _, mode := range []string{HotContractEnforce, HotContractWarn} {
		c, err := Parse([]byte("sharedCpus: \"0\"\nhotContract:\n  mode: " + mode + "\n"))
		if err != nil {
			t.Fatalf("mode %s: %v", mode, err)
		}
		if c.HotContractMode != mode {
			t.Errorf("mode = %q, want %q", c.HotContractMode, mode)
		}
	}
}

func TestHotContractModeRefusesAnythingElse(t *testing.T) {
	for _, mode := range []string{"off", "Warn", "true"} {
		_, err := Parse([]byte("sharedCpus: \"0\"\nhotContract:\n  mode: " + mode + "\n"))
		if err == nil || !strings.Contains(err.Error(), "hotContract.mode") {
			t.Errorf("mode %s: err = %v, want a refusal naming hotContract.mode", mode, err)
		}
	}
}

func TestHotContractRejectsUnknownKeys(t *testing.T) {
	_, err := Parse([]byte("sharedCpus: \"0\"\nhotContract:\n  mod: warn\n"))
	if err == nil {
		t.Fatal("an unknown hotContract key was accepted: strict parsing is lost")
	}
}

func TestHotContractModeInAProfile(t *testing.T) {
	data := []byte("nodeProfileLabel: p\nprofiles:\n  a:\n    sharedCpus: \"0\"\n    hotContract:\n      mode: warn\n")
	c, err := Resolve(data, "a")
	if err != nil {
		t.Fatal(err)
	}
	if c.HotContractMode != HotContractWarn {
		t.Fatalf("mode = %q, want warn", c.HotContractMode)
	}
	mixed := []byte("hotContract:\n  mode: warn\nnodeProfileLabel: p\nprofiles:\n  a:\n    sharedCpus: \"0\"\n")
	if _, err := Resolve(mixed, "a"); err == nil || !strings.Contains(err.Error(), "both set") {
		t.Fatalf("hotContract beside profiles: err = %v, want the legacy-and-profiles refusal", err)
	}
}

// An empty block, or one without a mode, is the default: the documented
// default is enforce, so it must not stop the plugin.
func TestHotContractEmptyBlockIsEnforce(t *testing.T) {
	for _, block := range []string{"hotContract: {}\n", "hotContract:\n  mode: \"\"\n", "hotContract:\n"} {
		c, err := Parse([]byte("sharedCpus: \"0\"\n" + block))
		if err != nil {
			t.Fatalf("%q: %v", block, err)
		}
		if c.HotContractMode != HotContractEnforce {
			t.Errorf("%q: mode = %q, want enforce", block, c.HotContractMode)
		}
	}
}

// The burst resource advertises BurstIDsPerCPU device IDs for each shared
// CPU, never a fixed 100,000: the kubelet's device manager does work per ID.
func TestBurstCapacityIsIDsPerSharedCPU(t *testing.T) {
	for shared, want := range map[int]int{1: 256, 2: 512, 16: 4096, MaxBurstSharedCPUs: MaxBurstSharedCPUs * 256, MaxBurstSharedCPUs + 100: MaxBurstSharedCPUs * 256} {
		if got := BurstCapacity(shared); got != want {
			t.Errorf("BurstCapacity(%d) = %d, want %d", shared, got, want)
		}
	}
	if BurstCapacity(0) != 0 {
		t.Error("no shared CPUs must advertise no burst IDs")
	}
	if got := BurstCapacity(1 << 20); got > 20000 {
		t.Errorf("BurstCapacity is %d: it must stay far below the old 100,000", got)
	}
}
