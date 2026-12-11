package notifier

import (
	"testing"
	"time"
)

// TestDisconnectStateDebounce: a blip shorter than the threshold never
// alerts; a sustained outage alerts exactly once; recovery alerts once.
func TestDisconnectStateDebounce(t *testing.T) {
	threshold := 5 * time.Minute
	t0 := time.Date(2026, 12, 11, 22, 0, 0, 0, time.Local)
	grace := t0 // no grace

	var s disconnectState
	// Blip: down 2 minutes, back up — no alert, no recovery.
	if a, r := s.observe(false, t0, threshold, grace); a || r {
		t.Errorf("blip start: alert=%v recovered=%v, want false/false", a, r)
	}
	if a, r := s.observe(false, t0.Add(2*time.Minute), threshold, grace); a || r {
		t.Errorf("blip mid: alert=%v recovered=%v, want false/false", a, r)
	}
	if a, r := s.observe(true, t0.Add(3*time.Minute), threshold, grace); a || r {
		t.Errorf("blip end: alert=%v recovered=%v, want false/false", a, r)
	}

	// Sustained outage: alert at threshold, not again after.
	t1 := t0.Add(10 * time.Minute)
	s.observe(false, t1, threshold, grace)
	if a, _ := s.observe(false, t1.Add(4*time.Minute), threshold, grace); a {
		t.Error("alerted before threshold")
	}
	if a, _ := s.observe(false, t1.Add(5*time.Minute), threshold, grace); !a {
		t.Error("no alert at threshold")
	}
	if a, _ := s.observe(false, t1.Add(30*time.Minute), threshold, grace); a {
		t.Error("alerted twice for one outage")
	}
	// Recovery: once.
	if _, r := s.observe(true, t1.Add(31*time.Minute), threshold, grace); !r {
		t.Error("no recovery alert")
	}
	if _, r := s.observe(true, t1.Add(32*time.Minute), threshold, grace); r {
		t.Error("recovery alerted twice")
	}
}

// TestDisconnectStateFlap: rapid flapping after a recovery must again
// persist for the full threshold before alerting.
func TestDisconnectStateFlap(t *testing.T) {
	threshold := 5 * time.Minute
	t0 := time.Date(2026, 12, 11, 22, 0, 0, 0, time.Local)
	var s disconnectState
	s.observe(false, t0, threshold, t0)
	if a, _ := s.observe(false, t0.Add(5*time.Minute), threshold, t0); !a {
		t.Fatal("expected first alert")
	}
	s.observe(true, t0.Add(6*time.Minute), threshold, t0)
	// Flap down/up every minute for 10 minutes: never alerts.
	for i := 0; i < 10; i++ {
		now := t0.Add(time.Duration(7+i) * time.Minute)
		if a, _ := s.observe(i%2 == 1, now, threshold, t0); a {
			t.Fatalf("flap alerted at minute %d", i)
		}
	}
}

// TestDisconnectStateStartupGrace: downtime observed during the startup
// grace window does not count toward the threshold.
func TestDisconnectStateStartupGrace(t *testing.T) {
	threshold := 5 * time.Minute
	t0 := time.Date(2026, 12, 11, 22, 0, 0, 0, time.Local)
	graceUntil := t0.Add(90 * time.Second)
	var s disconnectState
	// Down from the very first tick (initial connect still in flight).
	s.observe(false, t0, threshold, graceUntil)
	// At t0+5min only 3.5min of post-grace downtime: no alert yet.
	if a, _ := s.observe(false, t0.Add(5*time.Minute), threshold, graceUntil); a {
		t.Error("alerted counting grace-window downtime")
	}
	// At grace+threshold it alerts.
	if a, _ := s.observe(false, graceUntil.Add(threshold), threshold, graceUntil); !a {
		t.Error("no alert at grace+threshold")
	}
}
