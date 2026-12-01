// SPDX-License-Identifier: Apache-2.0

package config

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// An older image parses the ConfigMap strictly and has no --events flag, so a
// default-mode render must not carry what only this release knows. The chart
// and the image still move together at a release: events are on by default.
func TestChartDefaultModeRendersNoHotContractBlock(t *testing.T) {
	chart := chartRoot(t)
	out := helmOut(t, "template", "t", chart, "--set", "events.enabled=false")
	raw := configYAML(t, out)
	if strings.Contains(raw, "hotContract") {
		t.Errorf("an enforce-mode config carries a hotContract block an older image refuses:\n%s", raw)
	}
	if strings.Contains(out, "--events") {
		t.Error("--events is rendered with events.enabled=false: an older image has no such flag")
	}
	// An explicit enforce is the default too.
	raw = configYAML(t, helmOut(t, "template", "t", chart, "--set", "config.hotContract.mode=enforce"))
	if strings.Contains(raw, "hotContract") {
		t.Errorf("an explicit enforce still renders the block:\n%s", raw)
	}
	raw = configYAML(t, helmOut(t, "template", "t", chart, "--set", "config.hotContract.mode=warn"))
	if !strings.Contains(raw, "hotContract:") || !strings.Contains(raw, `mode: "warn"`) {
		t.Errorf("warn is not rendered:\n%s", raw)
	}
}

// config.profiles cannot sit beside a top-level hotContract in the binary, so
// the chart hands the top-level mode to each profile that sets none.
func TestChartProfilesInheritTheTopLevelMode(t *testing.T) {
	out := helmOut(t, "template", "t", chartRoot(t),
		"--set", "config.nodeProfileLabel=ergon.io/node-profile",
		"--set-string", "config.profiles.a.sharedCpus=0",
		"--set-string", "config.profiles.b.sharedCpus=1",
		"--set", "config.profiles.b.hotContract.mode=enforce",
		"--set", "config.hotContract.mode=warn")
	raw := configYAML(t, out)
	a, err := Resolve([]byte(raw), "a")
	if err != nil {
		t.Fatalf("%v\n%s", err, raw)
	}
	if a.HotContractMode != HotContractWarn {
		t.Errorf("profile a mode = %q, want the inherited warn\n%s", a.HotContractMode, raw)
	}
	b, err := Resolve([]byte(raw), "b")
	if err != nil {
		t.Fatal(err)
	}
	if b.HotContractMode != HotContractEnforce {
		t.Errorf("profile b mode = %q, want its own enforce", b.HotContractMode)
	}
}

// A null events block (a values file that unsets the default) must not crash
// the render: it means the default, which is on.
func TestChartNullEventsRendersTheDefault(t *testing.T) {
	out := helmOut(t, "template", "t", chartRoot(t), "--set", "events=null")
	if got := objectsOf(out, "ServiceAccount"); len(got) != 1 {
		t.Errorf("ServiceAccounts = %v, want the default events service account", got)
	}
	hasAll(t, out, "- --events")
}

func TestChartEventsRoleOnlyCreates(t *testing.T) {
	out := helmOut(t, "template", "t", chartRoot(t))
	hasAll(t, out, `resources: ["events"]`, `verbs: ["create"]`)
	if strings.Contains(out, `"patch"`) {
		t.Error("the events role grants patch: the plugin only creates Events")
	}
}

// installNotes renders NOTES.txt. `helm template` does not print notes and
// `helm install --dry-run` needs a cluster on some Helm 3 releases, so the
// file is rendered as a template of a copy of the chart.
func installNotes(t *testing.T, args ...string) string {
	t.Helper()
	dir := filepath.Join(t.TempDir(), "chart")
	if err := os.CopyFS(dir, os.DirFS(chartRoot(t))); err != nil {
		t.Fatal(err)
	}
	body, err := os.ReadFile(filepath.Join(dir, "templates/NOTES.txt"))
	if err != nil {
		t.Fatal(err)
	}
	// The notes become a named template, shown through a YAML block scalar.
	files := map[string]string{
		"templates/_notes.tpl":      `{{- define "notes-body" -}}` + string(body) + `{{- end -}}`,
		"templates/notes-copy.yaml": "notes: |\n{{ include \"notes-body\" . | indent 2 }}\n",
	}
	for name, content := range files {
		if err := os.WriteFile(filepath.Join(dir, name), []byte(content), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	return helmOut(t, append([]string{"template", "t", dir, "--show-only", "templates/notes-copy.yaml"}, args...)...)
}

// The NOTES explain command is rendered from the same hostContract values as
// the DaemonSet args, so it reads what the plugin reads.
func TestChartNotesExplainFollowsTheDaemonSetArgs(t *testing.T) {
	flags := map[string]string{
		"--kubelet-config":               "hostContract.kubeletConfig.enabled",
		"--kubelet-config-dir":           "hostContract.kubeletConfigDir.enabled",
		"--kubelet-config-host-path":     "hostContract.kubeletConfig.enabled",
		"--kubelet-config-dir-host-path": "hostContract.kubeletConfigDir.enabled",
		"--kubelet-configz":              "hostContract.kubeletConfigZ.enabled",
		"--kubelet-overrides":            "hostContract.kubeletOverrides.enabled",
		"--host-sys":                     "hostContract.sys.enabled",
		"--host-proc":                    "hostContract.proc.enabled",
	}
	for _, on := range []bool{false, true} {
		var sets []string
		if on {
			sets = []string{"--set", "hostContract.kubeletConfigDir.enabled=true",
				"--set", "hostContract.kubeletConfigZ.enabled=true",
				"--set", "hostContract.kubeletOverrides.enabled=true"}
		}
		notes := installNotes(t, sets...)
		var cmd string
		for _, line := range strings.Split(notes, "\n") {
			if strings.Contains(line, "/ergon-cpus explain") {
				cmd = line
			}
		}
		if cmd == "" {
			t.Fatalf("no explain command in NOTES:\n%s", notes)
		}
		ds := helmOut(t, append([]string{"template", "t", chartRoot(t)}, sets...)...)
		for flag := range flags {
			inDS := strings.Contains(ds, "- "+flag+"\n")
			inNotes := strings.Contains(cmd, " "+flag+" ")
			if inDS != inNotes {
				t.Errorf("%s: DaemonSet has it %v, the NOTES explain command has it %v\n%s", flag, inDS, inNotes, cmd)
			}
		}
	}
}
