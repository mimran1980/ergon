// SPDX-License-Identifier: Apache-2.0

// Package events posts a Kubernetes Warning Event on a pod, so the reason a
// hot create was refused shows in `kubectl describe pod`. It uses the plain
// in-cluster REST API (no client library).
//
// An NRI handler must not wait on I/O: NRI drops a plugin that takes longer
// than its request timeout. So Warn only queues the event; one worker posts
// it. A failed post is logged and never changes the refusal.
package events

import (
	"bytes"
	"context"
	"crypto/tls"
	"crypto/x509"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"net"
	"net/http"
	"net/url"
	"os"
	"strings"
	"sync"
	"sync/atomic"
	"time"
	"unicode/utf8"
)

const (
	// Component is the event source.
	Component = "ergon-shared-cpus"
	// MaxMessage is the Event API's message limit in bytes.
	MaxMessage = 1024
	// RateWindow is how long one pod and reason are quiet after an event.
	RateWindow = time.Minute

	queueSize   = 64
	postTimeout = 5 * time.Second
	// pruneAbove is the most entries the rate map holds. A pod pushed out by
	// more than this many newer ones may get a second event inside its
	// minute, which is harmless.
	pruneAbove = 1024
	// dropReport is how often the worker logs the count of events dropped on
	// a full queue. The NRI caller never logs it: a stuck log sink would
	// block the create.
	dropReport = 10 * time.Second

	tokenPath = "/var/run/secrets/kubernetes.io/serviceaccount/token"
	caPath    = "/var/run/secrets/kubernetes.io/serviceaccount/ca.crt"
)

// PodEvent is one Event to post on a pod.
type PodEvent struct {
	Namespace string
	Pod       string
	UID       string
	Reason    string
	Message   string
	// At is the event time.
	At time.Time
}

// Poster sends one event to the API.
type Poster interface {
	Post(ctx context.Context, ev PodEvent) error
}

// Recorder queues events, drops duplicates (one per pod per reason per
// RateWindow) and posts them from its own goroutine.
type Recorder struct {
	poster Poster
	log    *slog.Logger
	queue  chan PodEvent
	done   chan struct{}
	wg     sync.WaitGroup

	dropped atomic.Uint64

	mu   sync.Mutex
	now  func() time.Time
	last map[string]time.Time
	// ring holds the keys of last in insertion order, so the oldest is
	// evicted in O(1) when the map is full.
	ring []string
	head int
}

// NewRecorder starts a recorder that posts through p. Call Close to stop it.
func NewRecorder(p Poster, log *slog.Logger) *Recorder {
	r := &Recorder{
		poster: p, log: log,
		queue: make(chan PodEvent, queueSize),
		done:  make(chan struct{}),
		now:   time.Now,
		last:  map[string]time.Time{},
	}
	r.wg.Add(1)
	go r.run()
	return r
}

// SetClock replaces the clock the rate limit reads. For tests.
func (r *Recorder) SetClock(now func() time.Time) {
	r.mu.Lock()
	r.now = now
	r.mu.Unlock()
}

// Warn queues a Warning Event on a pod. It never blocks and never fails: a
// duplicate inside RateWindow, or a full queue, is dropped.
func (r *Recorder) Warn(namespace, pod, uid, reason, message string) {
	key := uid
	if key == "" {
		key = namespace + "/" + pod
	}
	key += "|" + reason
	r.mu.Lock()
	defer r.mu.Unlock()
	now := r.now()
	if t, ok := r.last[key]; ok && now.Sub(t) < RateWindow {
		return
	}
	// The pod is remembered only once its event is queued: a dropped event
	// must not silence the pod's next try.
	select {
	case r.queue <- PodEvent{Namespace: namespace, Pod: pod, UID: uid, Reason: reason, Message: message, At: now}:
		r.remember(key, now)
	default:
		r.dropped.Add(1)
	}
}

// remember records key at now. It holds r.mu. Each key sits in the ring once:
// a refresh keeps its slot, and a new key at capacity takes the slot of the
// oldest.
func (r *Recorder) remember(key string, now time.Time) {
	if _, ok := r.last[key]; ok {
		r.last[key] = now
		return
	}
	if len(r.ring) < pruneAbove {
		r.ring = append(r.ring, key)
	} else {
		delete(r.last, r.ring[r.head])
		r.ring[r.head] = key
		r.head = (r.head + 1) % pruneAbove
	}
	r.last[key] = now
}

// Dropped is the number of events dropped on a full queue.
func (r *Recorder) Dropped() uint64 { return r.dropped.Load() }

// Close stops the worker. Events still queued are dropped.
func (r *Recorder) Close() {
	close(r.done)
	r.wg.Wait()
}

func (r *Recorder) run() {
	defer r.wg.Done()
	tick := time.NewTicker(dropReport)
	defer tick.Stop()
	var reported uint64
	for {
		select {
		case <-r.done:
			return
		case <-tick.C:
			if n := r.dropped.Load(); n != reported {
				r.log.Warn("event queue was full; events dropped", "total", n)
				reported = n
			}
		case ev := <-r.queue:
			ctx, cancel := context.WithTimeout(context.Background(), postTimeout)
			if err := r.poster.Post(ctx, ev); err != nil {
				r.log.Warn("event post failed; the refusal is unchanged", "pod", ev.Namespace+"/"+ev.Pod,
					"reason", ev.Reason, "error", err.Error())
			}
			cancel()
		}
	}
}

// RESTPoster posts over the Kubernetes REST API.
type RESTPoster struct {
	// Base is the API server URL, for example https://10.0.0.1:443.
	Base string
	// Token returns the bearer token. It is called on every post: the
	// service-account token rotates.
	Token  func() (string, error)
	Client *http.Client
	// Node is the event source host.
	Node string
}

// NewInCluster returns a poster for the pod's own service account: the
// in-cluster address, the mounted CA and the mounted token (read on each
// post). It fails when the pod has no service-account token mounted.
func NewInCluster(node string) (*RESTPoster, error) {
	host, port := os.Getenv("KUBERNETES_SERVICE_HOST"), os.Getenv("KUBERNETES_SERVICE_PORT")
	if host == "" || port == "" {
		return nil, errors.New("events: kubernetes service address is empty")
	}
	if _, err := os.Stat(tokenPath); err != nil {
		return nil, fmt.Errorf("events: no service-account token (is automountServiceAccountToken on?): %w", err)
	}
	caPEM, err := os.ReadFile(caPath)
	if err != nil {
		return nil, fmt.Errorf("events: %w", err)
	}
	pool := x509.NewCertPool()
	if !pool.AppendCertsFromPEM(caPEM) {
		return nil, errors.New("events: ca.crt has no certificates")
	}
	return &RESTPoster{
		Base: "https://" + net.JoinHostPort(host, port),
		Token: func() (string, error) {
			b, err := os.ReadFile(tokenPath)
			return strings.TrimSpace(string(b)), err
		},
		Client: &http.Client{Transport: &http.Transport{TLSClientConfig: &tls.Config{RootCAs: pool, MinVersion: tls.VersionTLS12}}},
		Node:   node,
	}, nil
}

// Post creates the Event.
func (p *RESTPoster) Post(ctx context.Context, ev PodEvent) error {
	token, err := p.Token()
	if err != nil {
		return fmt.Errorf("service-account token: %w", err)
	}
	ts := ev.At.UTC().Format(time.RFC3339)
	body, err := json.Marshal(map[string]any{
		"apiVersion": "v1",
		"kind":       "Event",
		"metadata": map[string]any{
			"name":      fmt.Sprintf("%s.%x", ev.Pod, ev.At.UnixNano()),
			"namespace": ev.Namespace,
		},
		"involvedObject": map[string]any{
			"apiVersion": "v1", "kind": "Pod", "namespace": ev.Namespace, "name": ev.Pod, "uid": ev.UID,
		},
		"type":               "Warning",
		"reason":             ev.Reason,
		"message":            truncate(ev.Message, MaxMessage),
		"source":             map[string]any{"component": Component, "host": p.Node},
		"reportingComponent": Component,
		"reportingInstance":  p.Node,
		"firstTimestamp":     ts,
		"lastTimestamp":      ts,
		"count":              1,
	})
	if err != nil {
		return err
	}
	u := strings.TrimRight(p.Base, "/") + "/api/v1/namespaces/" + url.PathEscape(ev.Namespace) + "/events"
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, u, bytes.NewReader(body))
	if err != nil {
		return err
	}
	req.Header.Set("Authorization", "Bearer "+token)
	req.Header.Set("Content-Type", "application/json")
	client := p.Client
	if client == nil {
		client = http.DefaultClient
	}
	resp, err := client.Do(req)
	if err != nil {
		return err
	}
	defer resp.Body.Close()
	if resp.StatusCode/100 != 2 {
		msg, _ := io.ReadAll(io.LimitReader(resp.Body, 512))
		return fmt.Errorf("event API: %s: %s", resp.Status, strings.TrimSpace(string(msg)))
	}
	// Drain the answer so the connection is reused for the next Event.
	_, _ = io.Copy(io.Discard, io.LimitReader(resp.Body, 64<<10))
	return nil
}

// truncate cuts s to at most n bytes on a rune boundary.
func truncate(s string, n int) string {
	if len(s) <= n {
		return s
	}
	for n > 0 && !utf8.RuneStart(s[n]) {
		n--
	}
	return s[:n]
}
