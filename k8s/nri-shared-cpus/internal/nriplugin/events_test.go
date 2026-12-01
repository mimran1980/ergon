// SPDX-License-Identifier: Apache-2.0

package nriplugin

import (
	"strings"
	"sync"
	"testing"
)

type fakeNotifier struct {
	mu  sync.Mutex
	got []notice
}

type notice struct{ ns, pod, uid, reason, msg string }

func (f *fakeNotifier) Warn(ns, pod, uid, reason, msg string) {
	f.mu.Lock()
	f.got = append(f.got, notice{ns, pod, uid, reason, msg})
	f.mu.Unlock()
}

func TestRefusedHotCreatePostsOneEventWithTheSameShortText(t *testing.T) {
	p := installContract(t, brokenHotSources(t))
	n := &fakeNotifier{}
	p.SetNotifier(n)
	err := createHot(t, p)
	if err == nil {
		t.Fatal("create accepted")
	}
	if len(n.got) != 1 {
		t.Fatalf("%d events, want 1", len(n.got))
	}
	g := n.got[0]
	if g.reason != "ErgonSharedCpusRefused" || g.ns != "trading" || g.pod != "trader" || g.uid != "uid-1" {
		t.Errorf("event = %+v", g)
	}
	if !strings.Contains(err.Error(), g.msg) || !strings.Contains(g.msg, "node contract failed") {
		t.Errorf("event message %q is not the refusal's short text %q", g.msg, err.Error())
	}
}

func TestWarnModePostsAWarnedEventAndTheCreateGoesOn(t *testing.T) {
	p := warnPlugin(t, brokenHotSources(t))
	n := &fakeNotifier{}
	p.SetNotifier(n)
	if err := createHot(t, p); err != nil {
		t.Fatal(err)
	}
	if len(n.got) != 1 || n.got[0].reason != "ErgonSharedCpusWarned" {
		t.Fatalf("events = %+v, want one ErgonSharedCpusWarned", n.got)
	}
}

func TestACleanHotCreatePostsNoEvent(t *testing.T) {
	p := installContract(t, hotSources(t))
	n := &fakeNotifier{}
	p.SetNotifier(n)
	if err := createHot(t, p); err != nil {
		t.Fatal(err)
	}
	if len(n.got) != 0 {
		t.Fatalf("events = %+v on a clean create", n.got)
	}
}

// With no notifier (events off) the refusal is the same.
func TestRefusalWithoutANotifierIsUnchanged(t *testing.T) {
	p := installContract(t, brokenHotSources(t))
	if err := createHot(t, p); err == nil || !strings.Contains(err.Error(), "node contract failed") {
		t.Fatalf("err = %v", err)
	}
}

// Warn mode leaves a durable trace besides the log and the Event: a counter.
// The contract gauge is last-write-wins, so it alone loses a warned pod as
// soon as another hot pod passes.
func TestWarnModeCountsTheWarnedCreate(t *testing.T) {
	p := warnPlugin(t, brokenHotSources(t))
	if err := createHot(t, p); err != nil {
		t.Fatal(err)
	}
	if got := p.m.Counter("warned/node-contract"); got != 1 {
		t.Fatalf("warned/node-contract = %d, want 1", got)
	}
	if got := p.m.Counter("refused/node-contract"); got != 0 {
		t.Errorf("refused/node-contract = %d on a warned create", got)
	}
	var buf strings.Builder
	if err := p.m.Write(&buf); err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(buf.String(), `ergon_shared_cpus_warned_total{reason="node-contract"} 1`) {
		t.Errorf("metrics do not export the warned counter:\n%s", buf.String())
	}
}
