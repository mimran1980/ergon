// SPDX-License-Identifier: Apache-2.0

package deviceplugin

import (
	"context"
	"log/slog"
	"testing"

	pluginapi "k8s.io/kubelet/pkg/apis/deviceplugin/v1beta1"

	"github.com/mimran1980/ergon/k8s/nri-shared-cpus/internal/names"
)

func TestBurstAllocateSetsTheBurstEnvAndAnnotationOnly(t *testing.T) {
	p := NewBurst(512, slog.Default())
	resp, err := p.Allocate(context.Background(), &pluginapi.AllocateRequest{
		ContainerRequests: []*pluginapi.ContainerAllocateRequest{{DevicesIDs: p.IDs()[:2]}},
	})
	if err != nil {
		t.Fatal(err)
	}
	got := resp.ContainerResponses[0]
	if got.Annotations[names.BurstAnnotation] != "2" || got.Envs[names.EnvBurst] != "2" {
		t.Errorf("annotations %v envs %v, want the burst 2 (CPUs)", got.Annotations, got.Envs)
	}
	if _, ok := got.Annotations[names.MilliAnnotation]; ok {
		t.Errorf("the burst plugin set %s: it would forge the millicpu marker", names.MilliAnnotation)
	}
	if _, ok := got.Envs[names.EnvMilli]; ok {
		t.Errorf("the burst plugin set %s", names.EnvMilli)
	}
}

func TestMilliAllocateDoesNotSetTheBurst(t *testing.T) {
	p := New(5000, slog.Default())
	resp, err := p.Allocate(context.Background(), &pluginapi.AllocateRequest{
		ContainerRequests: []*pluginapi.ContainerAllocateRequest{{DevicesIDs: p.IDs()[:50]}},
	})
	if err != nil {
		t.Fatal(err)
	}
	got := resp.ContainerResponses[0]
	if _, ok := got.Annotations[names.BurstAnnotation]; ok {
		t.Errorf("the millicpu plugin set %s", names.BurstAnnotation)
	}
}

// The kubelet registers each resource on its own endpoint: two plugins
// sharing one socket would replace each other on every re-serve.
func TestBurstPluginHasItsOwnSocket(t *testing.T) {
	m, b := New(1, slog.Default()), NewBurst(1, slog.Default())
	if m.SocketName() == b.SocketName() || m.SocketPath() == b.SocketPath() {
		t.Fatalf("both plugins use %s", m.SocketName())
	}
	if m.SocketName() != SocketName {
		t.Errorf("the millicpu socket moved to %s: a running kubelet registration would break", m.SocketName())
	}
}
