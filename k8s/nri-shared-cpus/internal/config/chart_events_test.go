// SPDX-License-Identifier: Apache-2.0

package config

import (
	"strings"
	"testing"
)

func roleNames(out string) []string {
	var names []string
	for _, o := range objectsOf(out, "ClusterRole") {
		names = append(names, o)
	}
	return names
}

// objectsOf returns the names of the rendered objects of one kind.
func objectsOf(out, kind string) []string {
	var names []string
	for _, doc := range splitDocs(out) {
		s := string(doc)
		if strings.Contains(s, "\nkind: "+kind+"\n") || strings.HasPrefix(s, "kind: "+kind+"\n") {
			for _, line := range strings.Split(s, "\n") {
				if strings.HasPrefix(line, "  name: ") {
					names = append(names, strings.TrimSpace(strings.TrimPrefix(line, "  name: ")))
					break
				}
			}
		}
	}
	return names
}

func hasAll(t *testing.T, out string, want ...string) {
	t.Helper()
	for _, w := range want {
		if !strings.Contains(out, w) {
			t.Errorf("rendered chart lacks %q", w)
		}
	}
}

func TestChartEventsOnByDefault(t *testing.T) {
	out := helmOut(t, "template", "t", chartRoot(t))
	if got := objectsOf(out, "ServiceAccount"); len(got) != 1 {
		t.Fatalf("ServiceAccounts = %v, want 1", got)
	}
	roles := roleNames(out)
	if len(roles) != 1 || !strings.HasSuffix(roles[0], "-events") {
		t.Fatalf("ClusterRoles = %v, want one events role", roles)
	}
	hasAll(t, out, `resources: ["events"]`, `verbs: ["create"]`,
		"serviceAccountName:", "automountServiceAccountToken: true", "- --events")
	if strings.Contains(out, `resources: ["nodes"]`) {
		t.Error("the node role is rendered without profiles")
	}
	if !strings.Contains(out, "name: NODE_NAME") {
		t.Error("NODE_NAME is not set: the event source host is empty")
	}
}

func TestChartEventsOffRendersNoRBACAndNoToken(t *testing.T) {
	out := helmOut(t, "template", "t", chartRoot(t), "--set", "events.enabled=false")
	if got := objectsOf(out, "ServiceAccount"); len(got) != 0 {
		t.Errorf("ServiceAccounts = %v with events off", got)
	}
	if got := roleNames(out); len(got) != 0 {
		t.Errorf("ClusterRoles = %v with events off", got)
	}
	hasAll(t, out, "automountServiceAccountToken: false")
	if strings.Contains(out, "--events") || strings.Contains(out, `"events"`) {
		t.Error("events are still wired with events.enabled=false")
	}
}

func TestChartProfilesAndEvents(t *testing.T) {
	args := []string{"template", "t", chartRoot(t),
		"--set", "config.nodeProfileLabel=ergon.io/node-profile",
		"--set-string", "config.profiles.a.sharedCpus=0"}
	both := helmOut(t, args...)
	if got := roleNames(both); len(got) != 2 {
		t.Errorf("ClusterRoles = %v, want the node role and the events role", got)
	}
	only := helmOut(t, append(args, "--set", "events.enabled=false")...)
	roles := roleNames(only)
	if len(roles) != 1 || !strings.HasSuffix(roles[0], "-node") {
		t.Errorf("ClusterRoles = %v, want only the node role", roles)
	}
	if strings.Contains(only, "--events") {
		t.Error("--events set with events.enabled=false")
	}
	hasAll(t, only, "automountServiceAccountToken: true")
}

func TestChartRefusesAnUnknownEventsKey(t *testing.T) {
	cmd := helmCmd(t, "template", "t", chartRoot(t), "--set", "events.enabled=maybe")
	if out, err := cmd.CombinedOutput(); err == nil {
		t.Fatalf("events.enabled=maybe accepted:\n%s", out)
	}
}
