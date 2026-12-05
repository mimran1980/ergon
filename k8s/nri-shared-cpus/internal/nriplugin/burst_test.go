// SPDX-License-Identifier: Apache-2.0

package nriplugin

import (
	"context"
	"testing"

	"github.com/containerd/nri/pkg/api"

	"github.com/mimran1980/ergon/k8s/nri-shared-cpus/internal/config"
	"github.com/mimran1980/ergon/k8s/nri-shared-cpus/internal/cpuset"
	"github.com/mimran1980/ergon/k8s/nri-shared-cpus/internal/names"
)

// burstRequest is the 50 millicpus + 2 burst CPUs example on a node with two shared CPUs.
func burstRequest(milli, burst string) Request {
	r := baseRequest()
	r.Annotations = map[string]string{names.MilliAnnotation: milli}
	if burst != "" {
		r.Annotations[names.BurstAnnotation] = burst
	}
	return r
}

func TestAdmitBurstWidensTheCpuset(t *testing.T) {
	cfg := testConfig(t, "6-7")
	d, err := Admit(cfg, burstRequest("50", "2"))
	if err != nil {
		t.Fatal(err)
	}
	if d.Milli != 50 || d.Burst != 2 || d.Need != 2 {
		t.Fatalf("decision is %+v, want milli 50, burst 2, need 2", d)
	}
}

func TestAdmitBurstEqualToRequestIsNotAWidening(t *testing.T) {
	cfg := testConfig(t, "6-7")
	d, err := Admit(cfg, burstRequest("250", "1"))
	if err != nil {
		t.Fatal(err)
	}
	if d.Need != 1 || d.Burst != 1 {
		t.Fatalf("decision is %+v, want need 1", d)
	}
}

func TestAdmitBurstBelowRequestIsRefused(t *testing.T) {
	cfg := testConfig(t, "6-7")
	_, err := Admit(cfg, burstRequest("1500", "1"))
	wantRefusal(t, err, 10, "below")
	wantRefusal(t, err, 10, names.Resource)
}

func TestAdmitBurstAboveTheNodeIsRefused(t *testing.T) {
	cfg := testConfig(t, "6-7")
	_, err := Admit(cfg, burstRequest("50", "3"))
	wantRefusal(t, err, 10, "2 shared CPUs (6-7)")
	wantRefusal(t, err, 10, "at most 2")
}

func TestAdmitBurstWithoutARequestIsRefused(t *testing.T) {
	cfg := testConfig(t, "6-7")
	r := burstRequest("50", "2")
	delete(r.Annotations, names.MilliAnnotation)
	_, err := Admit(cfg, r)
	wantRefusal(t, err, 10, names.Resource)
}

func TestAdmitBurstUnparsableIsRefused(t *testing.T) {
	cfg := testConfig(t, "6-7")
	for _, v := range []string{"abc", "0", "-5", "1.5", "02", ""} {
		r := burstRequest("50", "")
		r.Annotations[names.BurstAnnotation] = v
		_, err := Admit(cfg, r)
		wantRefusal(t, err, 0, names.BurstAnnotation)
	}
}

func TestAdmitBurstEnvByHandIsRefused(t *testing.T) {
	cfg := testConfig(t, "6-7")
	r := baseRequest()
	r.Annotations = map[string]string{}
	r.Env = map[string]string{names.EnvBurst: "2"}
	_, err := Admit(cfg, r)
	wantRefusal(t, err, 7, "is set by hand")
}

func TestAdmitBurstPodAnnotationFallback(t *testing.T) {
	cfg := testConfig(t, "6-7", func(f *config.File) { f.AnnotationOptIn = true })
	r := baseRequest()
	r.Annotations = map[string]string{}
	r.PodAnnotations = map[string]string{
		names.OptInPrefix + "app":      "50",
		names.OptInBurstPrefix + "app": "2",
	}
	d, err := Admit(cfg, r)
	if err != nil {
		t.Fatal(err)
	}
	if d.Source != "annotation" || d.Milli != 50 || d.Burst != 2 || d.Need != 2 {
		t.Fatalf("decision is %+v", d)
	}
}

func TestAdmitBurstPodAnnotationWithoutRequestIsRefused(t *testing.T) {
	cfg := testConfig(t, "6-7", func(f *config.File) { f.AnnotationOptIn = true })
	r := baseRequest()
	r.Annotations = map[string]string{}
	r.PodAnnotations = map[string]string{names.OptInBurstPrefix + "app": "2"}
	_, err := Admit(cfg, r)
	wantRefusal(t, err, 10, names.Resource)
}

func TestAdmitBurstPodAnnotationIgnoredWhenTheResourceIsUsed(t *testing.T) {
	cfg := testConfig(t, "6-7", func(f *config.File) { f.AnnotationOptIn = true })
	r := burstRequest("50", "")
	r.PodAnnotations = map[string]string{names.OptInBurstPrefix + "app": "2"}
	d, err := Admit(cfg, r)
	if err != nil {
		t.Fatal(err)
	}
	if d.Burst != 0 || d.Need != 1 {
		t.Fatalf("a pod annotation widened a resource container: %+v", d)
	}
	if len(d.Warnings) == 0 {
		t.Error("no warning that the pod burst annotation was ignored")
	}
}

// burstContainer is a container on the test node whose two shared CPUs are
// 0 and 4 (one core).
func burstContainer(id, cpus string, env map[string]string, ann map[string]string) *api.Container {
	return ctr(id, cpus, env, ann)
}

func TestCreateBurstWidensToTwoSharedCPUsAndCountsTheRequestOnly(t *testing.T) {
	p := testPlugin(t, "0,4")
	c := burstContainer("ctr-1", "1,5", nil, map[string]string{
		names.MilliAnnotation: "50", names.BurstAnnotation: "2",
	})
	adj, _, err := p.CreateContainer(context.Background(), pod(), c)
	if err != nil {
		t.Fatal(err)
	}
	got, err := cpuset.Parse(adj.GetLinux().GetResources().GetCpu().GetCpus())
	if err != nil {
		t.Fatal(err)
	}
	if !got.Equals(cpuset.New(0, 1, 4, 5)) {
		t.Errorf("cpuset is %s, want 0,1,4,5 (2 exclusive + both shared)", got)
	}
	env := map[string]string{}
	for _, e := range adj.GetEnv() {
		env[e.Key] = e.Value
	}
	if env[names.EnvBurst] != "2" || env[names.EnvMilli] != "50" || env[names.EnvShared] != "0,4" {
		t.Errorf("env burst %q milli %q shared %q", env[names.EnvBurst], env[names.EnvMilli], env[names.EnvShared])
	}
	load, held := p.Table()
	if held != 1 {
		t.Fatalf("held = %d, want 1", held)
	}
	// The reservation is the 50 millicpus, split over the two CPUs.
	if load[0]+load[4] != 50 {
		t.Errorf("load is %v, want 50 millicpus in total: the burst is not reserved", load)
	}
}

func TestCreateWithoutBurstDoesNotSetTheBurstEnv(t *testing.T) {
	p := testPlugin(t, "0,4")
	c := burstContainer("ctr-1", "1,5", nil, map[string]string{names.MilliAnnotation: "250"})
	adj, _, err := p.CreateContainer(context.Background(), pod(), c)
	if err != nil {
		t.Fatal(err)
	}
	for _, e := range adj.GetEnv() {
		if e.Key == names.EnvBurst {
			t.Fatalf("%s set without a burst: %q", e.Key, e.Value)
		}
	}
}

func TestCreateBurstRefusalsAreCounted(t *testing.T) {
	p := testPlugin(t, "0,4")
	c := burstContainer("ctr-1", "1,5", nil, map[string]string{
		names.MilliAnnotation: "1500", names.BurstAnnotation: "1",
	})
	if _, _, err := p.CreateContainer(context.Background(), pod(), c); err == nil {
		t.Fatal("a burst below the request was accepted")
	}
	if got := p.m.Counter("refused/burst-below-request"); got != 1 {
		t.Errorf("refused/burst-below-request = %d, want 1", got)
	}
}

// A restart must keep a burst container: its two shared CPUs are what the
// marker asked for, not a foreign state.
func TestSynchronizeKeepsABurstContainer(t *testing.T) {
	p := testPlugin(t, "0,4")
	c := burstContainer("ctr-1", "1,5", map[string]string{
		names.EnvIsolated: "1,5",
		names.EnvShared:   "0,4",
		names.EnvMilli:    "50",
		names.EnvBurst:    "2",
	}, map[string]string{names.MilliAnnotation: "50", names.BurstAnnotation: "2"})
	c.State = api.ContainerState_CONTAINER_RUNNING
	updates, err := p.Synchronize(context.Background(), []*api.PodSandbox{pod()}, []*api.Container{c})
	if err != nil {
		t.Fatal(err)
	}
	if got := p.m.Counter("unhandled"); got != 0 {
		t.Fatalf("unhandled = %d: a burst container was treated as foreign", got)
	}
	if len(updates) != 1 || !sameCPUs(t, updates[0].GetLinux().GetResources().GetCpu().GetCpus(), "0,1,4,5") {
		t.Fatalf("updates = %v, want one re-widen to 0,1,4,5", updates)
	}
	load, held := p.Table()
	if held != 1 || load[0]+load[4] != 50 {
		t.Errorf("held %d load %v, want 1 container carrying 50 millicpus", held, load)
	}
}

func TestSynchronizeBurstMarkerWithTooFewSharedCPUsIsUnhandled(t *testing.T) {
	p := testPlugin(t, "0,4")
	c := burstContainer("ctr-1", "1,5", map[string]string{
		names.EnvIsolated: "1,5",
		names.EnvShared:   "0", // the burst asked for two
		names.EnvMilli:    "50",
		names.EnvBurst:    "2",
	}, map[string]string{names.MilliAnnotation: "50", names.BurstAnnotation: "2"})
	c.State = api.ContainerState_CONTAINER_RUNNING
	if _, err := p.Synchronize(context.Background(), []*api.PodSandbox{pod()}, []*api.Container{c}); err != nil {
		t.Fatal(err)
	}
	if got := p.m.Counter("unhandled"); got != 1 {
		t.Errorf("unhandled = %d, want 1", got)
	}
}

func TestUpdateRewidensABurstContainerToBothSharedCPUs(t *testing.T) {
	p := testPlugin(t, "0,4")
	c := burstContainer("ctr-1", "0,1,4,5", map[string]string{
		names.EnvIsolated: "1,5",
		names.EnvShared:   "0,4",
		names.EnvBurst:    "2",
		names.EnvMilli:    "50",
	}, map[string]string{names.MilliAnnotation: "50", names.BurstAnnotation: "2"})
	res := &api.LinuxResources{Cpu: &api.LinuxCPU{Cpus: "1,5"}}
	updates, err := p.UpdateContainer(context.Background(), pod(), c, res)
	if err != nil {
		t.Fatal(err)
	}
	if len(updates) != 1 || !sameCPUs(t, updates[0].GetLinux().GetResources().GetCpu().GetCpus(), "0,1,4,5") {
		t.Fatalf("updates = %v, want one re-widen to 0,1,4,5", updates)
	}
	if got := p.m.Counter("unhandled"); got != 0 {
		t.Errorf("unhandled = %d", got)
	}
}

// The width is max(ceil(request/1000), burst): 1500 millicpus need two CPUs,
// so a burst of one is below the request, and a burst of two is the request.
func TestAdmitBurstWidthIsTheLargerOfRequestAndBurst(t *testing.T) {
	cfg := testConfig(t, "6-8")
	d, err := Admit(cfg, burstRequest("1500", "2"))
	if err != nil {
		t.Fatal(err)
	}
	if d.Need != 2 {
		t.Errorf("need = %d, want 2", d.Need)
	}
	d, err = Admit(cfg, burstRequest("1500", "3"))
	if err != nil {
		t.Fatal(err)
	}
	if d.Need != 3 || d.Milli != 1500 {
		t.Errorf("decision %+v, want need 3 and milli 1500 (the load counts the request only)", d)
	}
}

// The request came from the pod annotation and the burst from the resource:
// the old text said "request both", though the pod had asked for millicpus.
func TestAdmitBurstResourceWithAnAnnotationRequestSaysWhy(t *testing.T) {
	cfg := testConfig(t, "6-7", func(f *config.File) { f.AnnotationOptIn = true })
	r := baseRequest()
	r.Annotations = map[string]string{names.BurstAnnotation: "2"}
	r.PodAnnotations = map[string]string{names.OptInPrefix + "app": "50"}
	_, err := Admit(cfg, r)
	wantRefusal(t, err, 10, "pod annotation")
	wantRefusal(t, err, 10, names.OptInBurstPrefix+"app")
}

// A restart must keep an annotation-sourced burst container too.
func TestSynchronizeKeepsAnAnnotationBurstContainer(t *testing.T) {
	p := testPlugin(t, "0,4", func(f *config.File) { f.AnnotationOptIn = true })
	sb := pod()
	sb.Annotations = map[string]string{
		names.OptInPrefix + "app":      "50",
		names.OptInBurstPrefix + "app": "2",
	}
	c := burstContainer("ctr-1", "1,5", map[string]string{
		names.EnvIsolated: "1,5",
		names.EnvShared:   "0,4",
		names.EnvMilli:    "50",
		names.EnvBurst:    "2",
	}, nil)
	c.State = api.ContainerState_CONTAINER_RUNNING
	updates, err := p.Synchronize(context.Background(), []*api.PodSandbox{sb}, []*api.Container{c})
	if err != nil {
		t.Fatal(err)
	}
	if got := p.m.Counter("unhandled"); got != 0 {
		t.Fatalf("unhandled = %d: an annotation burst container was treated as foreign", got)
	}
	if len(updates) != 1 || !sameCPUs(t, updates[0].GetLinux().GetResources().GetCpu().GetCpus(), "0,1,4,5") {
		t.Fatalf("updates = %v, want one re-widen to 0,1,4,5", updates)
	}
}

// A burst below ceil(request/1000) is not a state this plugin writes.
func TestSynchronizeBurstBelowTheRequestIsUnhandled(t *testing.T) {
	p := testPlugin(t, "0,4")
	c := burstContainer("ctr-1", "1,5", map[string]string{
		names.EnvIsolated: "1,5",
		names.EnvShared:   "0,4",
		names.EnvMilli:    "1500",
		names.EnvBurst:    "1",
	}, map[string]string{names.MilliAnnotation: "1500", names.BurstAnnotation: "1"})
	c.State = api.ContainerState_CONTAINER_RUNNING
	if _, err := p.Synchronize(context.Background(), []*api.PodSandbox{pod()}, []*api.Container{c}); err != nil {
		t.Fatal(err)
	}
	if got := p.m.Counter("unhandled"); got != 1 {
		t.Errorf("unhandled = %d, want 1", got)
	}
}

// A container that is started with a burst marker but whose env was written
// before the burst existed is not ours: the shared set is too small.
func TestSynchronizeBurstMarkerOnAnOldContainerIsUnhandled(t *testing.T) {
	p := testPlugin(t, "0,4")
	c := burstContainer("ctr-1", "1,5", map[string]string{
		names.EnvIsolated: "1,5",
		names.EnvShared:   "0",
		names.EnvMilli:    "50",
	}, map[string]string{names.MilliAnnotation: "50", names.BurstAnnotation: "2"})
	c.State = api.ContainerState_CONTAINER_RUNNING
	if _, err := p.Synchronize(context.Background(), []*api.PodSandbox{pod()}, []*api.Container{c}); err != nil {
		t.Fatal(err)
	}
	if got := p.m.Counter("unhandled"); got != 1 {
		t.Errorf("unhandled = %d, want 1", got)
	}
}
