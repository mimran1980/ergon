// SPDX-License-Identifier: Apache-2.0

package events

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"io"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"strconv"
	"strings"
	"sync"
	"testing"
	"time"
	"unicode/utf8"
)

type fakePoster struct {
	mu    sync.Mutex
	got   []PodEvent
	err   error
	block chan struct{}
	seen  chan struct{}
}

func newFake() *fakePoster { return &fakePoster{seen: make(chan struct{}, 1024)} }

func (f *fakePoster) Post(_ context.Context, ev PodEvent) error {
	if f.block != nil {
		<-f.block
	}
	f.mu.Lock()
	f.got = append(f.got, ev)
	f.mu.Unlock()
	f.seen <- struct{}{}
	return f.err
}

func (f *fakePoster) count() int {
	f.mu.Lock()
	defer f.mu.Unlock()
	return len(f.got)
}

func (f *fakePoster) waitFor(t *testing.T, n int) {
	t.Helper()
	for i := 0; i < n; i++ {
		select {
		case <-f.seen:
		case <-time.After(2 * time.Second):
			t.Fatalf("only %d of %d events were posted", i, n)
		}
	}
}

type clock struct {
	mu sync.Mutex
	t  time.Time
}

func (c *clock) now() time.Time { c.mu.Lock(); defer c.mu.Unlock(); return c.t }
func (c *clock) add(d time.Duration) {
	c.mu.Lock()
	c.t = c.t.Add(d)
	c.mu.Unlock()
}

func quiet() *slog.Logger { return slog.New(slog.NewTextHandler(io.Discard, nil)) }

func TestOneEventPerPodPerReasonPerMinute(t *testing.T) {
	f := newFake()
	c := &clock{t: time.Unix(1_000_000, 0)}
	r := NewRecorder(f, quiet())
	r.SetClock(c.now)
	defer r.Close()

	for i := 0; i < 5; i++ {
		r.Warn("trading", "trader", "uid-1", "ErgonSharedCpusRefused", "m")
	}
	f.waitFor(t, 1)
	time.Sleep(50 * time.Millisecond)
	if f.count() != 1 {
		t.Fatalf("%d events for five refusals in one minute, want 1", f.count())
	}
	// Another pod and another reason each get their own.
	r.Warn("trading", "other", "uid-2", "ErgonSharedCpusRefused", "m")
	r.Warn("trading", "trader", "uid-1", "ErgonSharedCpusWarned", "m")
	f.waitFor(t, 2)
	// A minute later the same pod and reason posts again.
	c.add(61 * time.Second)
	r.Warn("trading", "trader", "uid-1", "ErgonSharedCpusRefused", "m")
	f.waitFor(t, 1)
	if f.count() != 4 {
		t.Fatalf("%d events, want 4", f.count())
	}
}

func TestWarnNeverBlocksTheCaller(t *testing.T) {
	f := newFake()
	f.block = make(chan struct{})
	r := NewRecorder(f, quiet())
	defer func() { close(f.block); r.Close() }()
	done := make(chan struct{})
	go func() {
		for i := 0; i < 500; i++ {
			r.Warn("ns", "pod", "uid-"+strings.Repeat("x", i%7)+string(rune('a'+i%26))+string(rune('a'+i/26)), "R", "m")
		}
		close(done)
	}()
	select {
	case <-done:
	case <-time.After(2 * time.Second):
		t.Fatal("Warn blocked on a stuck poster: NRI would drop the plugin")
	}
}

func TestAPIErrorIsLoggedAndDoesNotPanic(t *testing.T) {
	f := newFake()
	f.err = errors.New("boom")
	var buf bytes.Buffer
	var mu sync.Mutex
	r := NewRecorder(f, slog.New(slog.NewTextHandler(&lockedWriter{&buf, &mu}, nil)))
	defer r.Close()
	r.Warn("ns", "pod", "u", "R", "m")
	f.waitFor(t, 1)
	deadline := time.Now().Add(2 * time.Second)
	for time.Now().Before(deadline) {
		mu.Lock()
		s := buf.String()
		mu.Unlock()
		if strings.Contains(s, "boom") && strings.Contains(s, "event") {
			return
		}
		time.Sleep(10 * time.Millisecond)
	}
	t.Fatal("a failed post was not logged")
}

type lockedWriter struct {
	b *bytes.Buffer
	m *sync.Mutex
}

func (w *lockedWriter) Write(p []byte) (int, error) {
	w.m.Lock()
	defer w.m.Unlock()
	return w.b.Write(p)
}

func TestRESTPosterSendsAWarningEventWithTheCurrentToken(t *testing.T) {
	var gotPath, gotAuth, gotMethod string
	var body map[string]any
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, req *http.Request) {
		gotPath, gotAuth, gotMethod = req.URL.Path, req.Header.Get("Authorization"), req.Method
		_ = json.NewDecoder(req.Body).Decode(&body)
		w.WriteHeader(http.StatusCreated)
	}))
	defer srv.Close()
	token := "t1"
	p := &RESTPoster{Base: srv.URL, Client: srv.Client(), Node: "node-a",
		Token: func() (string, error) { return token, nil }}
	ev := PodEvent{Namespace: "trading", Pod: "trader", UID: "uid-1", Reason: "ErgonSharedCpusRefused", Message: "msg", At: time.Unix(1_000_000, 0)}
	if err := p.Post(context.Background(), ev); err != nil {
		t.Fatal(err)
	}
	if gotMethod != http.MethodPost || gotPath != "/api/v1/namespaces/trading/events" || gotAuth != "Bearer t1" {
		t.Fatalf("method %s path %s auth %s", gotMethod, gotPath, gotAuth)
	}
	if body["type"] != "Warning" || body["reason"] != "ErgonSharedCpusRefused" || body["message"] != "msg" {
		t.Errorf("body = %v", body)
	}
	obj, _ := body["involvedObject"].(map[string]any)
	if obj["kind"] != "Pod" || obj["name"] != "trader" || obj["uid"] != "uid-1" || obj["namespace"] != "trading" {
		t.Errorf("involvedObject = %v", obj)
	}
	src, _ := body["source"].(map[string]any)
	if src["component"] != "ergon-shared-cpus" || src["host"] != "node-a" {
		t.Errorf("source = %v", src)
	}
	// The service-account token rotates: it is read again on every post.
	token = "t2"
	if err := p.Post(context.Background(), ev); err != nil {
		t.Fatal(err)
	}
	if gotAuth != "Bearer t2" {
		t.Errorf("second post used %q, want the rotated token", gotAuth)
	}
}

func TestRESTPosterRefusedByTheAPIIsAnError(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		http.Error(w, "forbidden", http.StatusForbidden)
	}))
	defer srv.Close()
	p := &RESTPoster{Base: srv.URL, Client: srv.Client(), Token: func() (string, error) { return "t", nil }}
	err := p.Post(context.Background(), PodEvent{Namespace: "ns", Pod: "p", Reason: "R", Message: "m", At: time.Now()})
	if err == nil || !strings.Contains(err.Error(), "403") {
		t.Fatalf("err = %v, want the 403", err)
	}
}

func TestRESTPosterCutsTheMessageAtTheAPILimit(t *testing.T) {
	var body map[string]any
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, req *http.Request) {
		_ = json.NewDecoder(req.Body).Decode(&body)
		w.WriteHeader(http.StatusCreated)
	}))
	defer srv.Close()
	p := &RESTPoster{Base: srv.URL, Client: srv.Client(), Token: func() (string, error) { return "t", nil }}
	long := strings.Repeat("é", 2000)
	if err := p.Post(context.Background(), PodEvent{Namespace: "ns", Pod: "p", Reason: "R", Message: long, At: time.Now()}); err != nil {
		t.Fatal(err)
	}
	msg, _ := body["message"].(string)
	if len(msg) > MaxMessage || !utf8.ValidString(msg) || len(msg) < MaxMessage-4 {
		t.Fatalf("message is %d bytes (valid utf8 %v), want just under %d", len(msg), utf8.ValidString(msg), MaxMessage)
	}
}

func TestRESTPosterTokenErrorIsAnError(t *testing.T) {
	p := &RESTPoster{Base: "http://127.0.0.1:1", Token: func() (string, error) { return "", errors.New("no token") }}
	if err := p.Post(context.Background(), PodEvent{Namespace: "ns", Pod: "p", Reason: "R", Message: "m", At: time.Now()}); err == nil {
		t.Fatal("a missing token posted anyway")
	}
}

// A pod whose event was dropped (full queue) must not be silenced for a
// minute: the dedupe entry is recorded only after the event was queued.
func TestADroppedEventDoesNotSilenceThePod(t *testing.T) {
	f := newFake()
	f.block = make(chan struct{})
	c := &clock{t: time.Unix(1_000_000, 0)}
	r := NewRecorder(f, quiet())
	r.SetClock(c.now)
	var once sync.Once
	release := func() { once.Do(func() { close(f.block) }) }
	defer func() { release(); r.Close() }()
	// One event is in the worker (taken off the queue, blocked in the poster):
	// wait for that before filling, or the fill races the worker's first read
	// and the queue drops one event too many.
	r.Warn("ns", "filler", "uid-first", "R", "m")
	waitUntil(t, func() bool { return len(r.queue) == 0 })
	for i := 0; i < queueSize; i++ {
		r.Warn("ns", "filler", "uid-"+string(rune('a'+i%26))+string(rune('A'+i/26)), "R", "m")
	}
	waitUntil(t, func() bool { return len(r.queue) == queueSize })
	r.Warn("ns", "victim", "uid-victim", "R", "m")
	if r.Dropped() != 1 {
		t.Fatalf("dropped = %d, want 1", r.Dropped())
	}
	release()
	f.waitFor(t, queueSize+1)
	// Same minute, same pod and reason: the dropped event is tried again.
	r.Warn("ns", "victim", "uid-victim", "R", "m")
	f.waitFor(t, 1)
	if got := f.lastPod(); got != "victim" {
		t.Fatalf("last posted pod = %q, want victim", got)
	}
}

func (f *fakePoster) lastPod() string {
	f.mu.Lock()
	defer f.mu.Unlock()
	if len(f.got) == 0 {
		return ""
	}
	return f.got[len(f.got)-1].Pod
}

func waitUntil(t *testing.T, cond func() bool) {
	t.Helper()
	deadline := time.Now().Add(2 * time.Second)
	for time.Now().Before(deadline) {
		if cond() {
			return
		}
		time.Sleep(5 * time.Millisecond)
	}
	t.Fatal("condition not reached")
}

// The dedupe map is bounded in O(1) per call: a flood of distinct pods keeps
// it at pruneAbove entries, with no scan under the caller's lock.
func TestTheDedupeMapStaysBounded(t *testing.T) {
	r := NewRecorder(nopPoster{}, quiet())
	defer r.Close()
	for i := 0; i < 5*pruneAbove; i++ {
		r.Warn("ns", "p", "uid-"+strconvItoa(i), "R", "m")
	}
	r.mu.Lock()
	n := len(r.last)
	r.mu.Unlock()
	if n > pruneAbove {
		t.Fatalf("dedupe map has %d entries, want at most %d", n, pruneAbove)
	}
}

func strconvItoa(i int) string { return strconv.Itoa(i) }

// nopPoster accepts every event and records nothing.
type nopPoster struct{}

func (nopPoster) Post(context.Context, PodEvent) error { return nil }

// blockingHandler is a log sink that never returns: a stuck stderr.
type blockingHandler struct{ release chan struct{} }

func (h blockingHandler) Enabled(context.Context, slog.Level) bool  { return true }
func (h blockingHandler) Handle(context.Context, slog.Record) error { <-h.release; return nil }
func (h blockingHandler) WithAttrs([]slog.Attr) slog.Handler        { return h }
func (h blockingHandler) WithGroup(string) slog.Handler             { return h }

// A full queue must not log on the NRI caller's thread: with a stuck log sink
// Warn still returns, and the drop is counted instead.
func TestAFullQueueNeverLogsInlineOnTheCaller(t *testing.T) {
	f := newFake()
	f.block = make(chan struct{})
	h := blockingHandler{release: make(chan struct{})}
	r := NewRecorder(f, slog.New(h))
	defer func() { close(h.release); close(f.block); r.Close() }()
	done := make(chan struct{})
	go func() {
		for i := 0; i < queueSize*3; i++ {
			r.Warn("ns", "pod", "uid-"+strconvItoa(i), "R", "m")
		}
		close(done)
	}()
	select {
	case <-done:
	case <-time.After(2 * time.Second):
		t.Fatal("Warn blocked on a stuck log sink with a full queue")
	}
	if r.Dropped() == 0 {
		t.Fatal("no drops were counted")
	}
}
