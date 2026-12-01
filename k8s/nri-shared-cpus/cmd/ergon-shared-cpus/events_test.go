// SPDX-License-Identifier: Apache-2.0

package main

import (
	"bytes"
	"log/slog"
	"strings"
	"testing"
)

func TestEventsOffBuildsNoRecorder(t *testing.T) {
	if r := newEventRecorder(false, "node-a", slog.Default()); r != nil {
		t.Fatal("a recorder with --events off")
	}
}

// Events are best effort: no service account in the pod is a logged warning,
// not a start-up failure.
func TestEventsOnWithoutAServiceAccountIsLoggedNotFatal(t *testing.T) {
	t.Setenv("KUBERNETES_SERVICE_HOST", "")
	var buf bytes.Buffer
	log := slog.New(slog.NewTextHandler(&buf, nil))
	if r := newEventRecorder(true, "node-a", log); r != nil {
		t.Fatal("a recorder without an API address")
	}
	if !strings.Contains(buf.String(), "events") {
		t.Fatalf("nothing logged: %q", buf.String())
	}
}
