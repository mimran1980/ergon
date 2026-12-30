// SPDX-License-Identifier: Apache-2.0

package nriplugin

import (
	"context"
	"os"
	"path/filepath"
	"testing"

	"github.com/mimran1980/ergon/k8s/nri-shared-cpus/internal/names"
)

// The cgroupfs driver sends paths with a leading slash, relative to the cgroup
// mount: "/kubepods/<pod>/<container>". The container's own cgroup does not
// exist yet at create; the pod's does.
func TestCgroupfsDriverPaths(t *testing.T) {
	root := t.TempDir()
	podDir := filepath.Join(root, "kubepods/pod-1")
	if err := os.MkdirAll(podDir, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(podDir, "hugetlb.2MB.max"), []byte("16777216\n"), 0o644); err != nil {
		t.Fatal(err)
	}

	p := testPlugin(t, "0,4")
	p.cfg.CgroupRoot = root
	c := withCgroupsPath(ctr("ctr-1", "1,5", nil, map[string]string{
		names.MilliAnnotation:            "500",
		names.CpuPartitionPrefix + "app": names.CpuPartitionValue,
	}), "/kubepods/pod-1/ctr-1")
	adj, _, err := p.CreateContainer(context.Background(), pod(), c)
	if err != nil {
		t.Fatal(err)
	}
	want := filepath.Join(podDir, "ctr-1", names.CpuPartitionChild)
	if got := adjEnv(adj)[names.EnvIsolatedCgroup]; got != want {
		t.Errorf("%s = %q, want %q", names.EnvIsolatedCgroup, got, want)
	}

	// With no cgroup parent from the sandbox, the pod is the container's parent.
	if got := hugepageLimitFromCgroup(root, "", "/kubepods/pod-1/ctr-1"); got != 16777216 {
		t.Errorf("derived cgroupfs pod limit = %d, want 16777216", got)
	}

	// A leading slash is still no way out of the cgroup root.
	for _, path := range []string{"/", "/..", "/../etc/x", "/kubepods/../../etc/x", "/other/pod/ctr"} {
		if got, err := cgroupFsPath(root, path); err == nil {
			t.Errorf("cgroupFsPath(%q) = %q, want a refusal", path, got)
		}
	}
}
