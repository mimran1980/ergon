// SPDX-License-Identifier: Apache-2.0

package nriplugin

import (
	"context"
	"net/http"
	"net/http/httptest"
	"os"
	"strings"
	"testing"

	"github.com/mimran1980/ergon/k8s/nri-shared-cpus/internal/config"
	"github.com/mimran1980/ergon/k8s/nri-shared-cpus/internal/cpuset"
	"github.com/mimran1980/ergon/k8s/nri-shared-cpus/internal/names"
)

func contractFunc(src config.Sources) func(shared, exclusive cpuset.Set) error {
	return func(shared, exclusive cpuset.Set) error {
		return config.CheckContract(src, shared, exclusive)
	}
}

// brokenHotSources is a node with two faults: the quota is off and the
// reserved set no longer covers the helpers.
func brokenHotSources(t *testing.T) config.Sources {
	t.Helper()
	src := hotSources(t)
	body := hotKubelet("\"0\"", "false")
	if err := os.WriteFile(src.KubeletConfig, []byte(body), 0o644); err != nil {
		t.Fatal(err)
	}
	return src
}

func createHot(t *testing.T, p testPluginResult) error {
	t.Helper()
	pd := pod()
	pd.Labels = map[string]string{names.LatencyLabel: names.LatencyHot}
	_, _, err := p.CreateContainer(context.Background(), pd, ctr("ctr-hot", "1,5", nil, map[string]string{names.MilliAnnotation: "250"}))
	return err
}

func metricsText(p testPluginResult) string {
	rec := httptest.NewRecorder()
	p.m.Handler().ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "/metrics", nil))
	return rec.Body.String()
}

func TestHotRefusalIsOneShortRankedLine(t *testing.T) {
	p := installContract(t, brokenHotSources(t))
	err := createHot(t, p)
	if err == nil {
		t.Fatal("a broken node accepted a hot create")
	}
	msg := err.Error()
	if strings.Contains(msg, "\n") {
		t.Fatalf("the refusal has a newline: %q", msg)
	}
	for _, want := range []string{"node contract failed", "1) cpu-cfs-quota", "observed", "expected", "fix", "cpuCFSQuota disabled"} {
		if !strings.Contains(msg, want) {
			t.Errorf("message %q lacks %q", msg, want)
		}
	}
	if got := p.m.Counter("refused/node-contract"); got != 1 {
		t.Errorf("refused/node-contract = %d, want 1: the metric label is stable", got)
	}
}

func TestWarnModeLetsAHotCreateProceedAndSaysSo(t *testing.T) {
	p := warnPlugin(t, brokenHotSources(t))
	if err := createHot(t, p); err != nil {
		t.Fatalf("warn mode refused the create: %v", err)
	}
	if !strings.Contains(metricsText(p), "ergon_shared_cpus_contract_ok 0") {
		t.Errorf("the contract gauge is not 0 after a failing check in warn mode")
	}
	if got := p.m.Counter("refused/node-contract"); got != 0 {
		t.Errorf("refused/node-contract = %d: a create that proceeded is not a refusal", got)
	}
}

func TestEnforceModeStillRefuses(t *testing.T) {
	p := installContract(t, brokenHotSources(t))
	if err := createHot(t, p); err == nil {
		t.Fatal("enforce mode accepted a broken node")
	}
	if !strings.Contains(metricsText(p), "ergon_shared_cpus_contract_ok 0") {
		t.Error("the contract gauge is not 0 after a refusal")
	}
}

func TestWarnModeNeverCoversAMissingContract(t *testing.T) {
	// No contract function installed: the plugin cannot even check. That stays
	// a refusal in every mode.
	p := testPlugin(t, "0,4", func(f *config.File) {
		f.HotContract = &config.HotContractFile{Mode: config.HotContractWarn}
	})
	if err := createHot(t, p); err == nil || !strings.Contains(err.Error(), "node contract is not configured") {
		t.Fatalf("err = %v", err)
	}
}

func warnPlugin(t *testing.T, src config.Sources) testPluginResult {
	t.Helper()
	p := testPlugin(t, "0,4", func(f *config.File) {
		f.HotContract = &config.HotContractFile{Mode: config.HotContractWarn}
	})
	p.SetHostContract(contractFunc(src))
	return p
}
