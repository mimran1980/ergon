// SPDX-License-Identifier: Apache-2.0

package main

import (
	"os"
	"path/filepath"
	"testing"
)

// The explain logic and its output are tested in internal/config. This is
// the wiring: the subcommand exists, and a missing shared list is a usage
// error (exit 2), not an unknown command.
func TestExplainIsWired(t *testing.T) {
	dir := t.TempDir()
	out, err := os.Create(filepath.Join(dir, "out"))
	if err != nil {
		t.Fatal(err)
	}
	defer out.Close()
	errf, err := os.Create(filepath.Join(dir, "err"))
	if err != nil {
		t.Fatal(err)
	}
	defer errf.Close()
	if code := run([]string{"explain"}, nil, os.Stdin, out, errf); code != 2 {
		t.Fatalf("explain with no shared list exited %d, want 2", code)
	}
	b, _ := os.ReadFile(errf.Name())
	if len(b) == 0 || string(b[:20]) == "ergon-cpus: unknown " {
		t.Fatalf("stderr = %q, want the explain usage message", b)
	}
}
