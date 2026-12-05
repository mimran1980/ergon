// SPDX-License-Identifier: Apache-2.0

package nriplugin

import (
	"context"
	"errors"
	"testing"
	"time"
)

// A request that is already over must not start a node check: on a node whose
// read is stuck it would hold one of the few slots live requests need.
func TestNoCheckStartsForAFinishedRequest(t *testing.T) {
	cancelled, cancel := context.WithCancel(context.Background())
	cancel()
	late, cancelLate := context.WithDeadline(context.Background(), time.Now().Add(-time.Second))
	defer cancelLate()
	for name, ctx := range map[string]context.Context{"cancelled": cancelled, "past its deadline": late} {
		slots := make(chan struct{}, maxStuckChecks)
		release := make(chan struct{})
		for range 200 {
			err := withinDeadline(ctx, slots, func() error { <-release; return nil })
			if !errors.Is(err, errSlowCheck) {
				t.Fatalf("%s: err = %v, want errSlowCheck", name, err)
			}
		}
		if n := len(slots); n != 0 {
			t.Errorf("%s: %d slots held by checks nobody waits for", name, n)
		}
		close(release)
	}
}
