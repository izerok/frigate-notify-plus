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
	if a, r, _ := s.observe(false, t0, threshold, 0, grace, true); a || r {
		t.Errorf("blip start: alert=%v recovered=%v, want false/false", a, r)
	}
	if a, r, _ := s.observe(false, t0.Add(2*time.Minute), threshold, 0, grace, true); a || r {
		t.Errorf("blip mid: alert=%v recovered=%v, want false/false", a, r)
	}
	if a, r, _ := s.observe(true, t0.Add(3*time.Minute), threshold, 0, grace, true); a || r {
		t.Errorf("blip end: alert=%v recovered=%v, want false/false", a, r)
	}

	// Sustained outage: alert at threshold, not again after.
	t1 := t0.Add(10 * time.Minute)
	s.observe(false, t1, threshold, 0, grace, true)
	if a, _, _ := s.observe(false, t1.Add(4*time.Minute), threshold, 0, grace, true); a {
		t.Error("alerted before threshold")
	}
	if a, _, _ := s.observe(false, t1.Add(5*time.Minute), threshold, 0, grace, true); !a {
		t.Error("no alert at threshold")
	}
	if a, _, _ := s.observe(false, t1.Add(30*time.Minute), threshold, 0, grace, true); a {
		t.Error("alerted twice for one outage")
	}
	// Recovery: once.
	if _, r, _ := s.observe(true, t1.Add(31*time.Minute), threshold, 0, grace, true); !r {
		t.Error("no recovery alert")
	}
	if _, r, _ := s.observe(true, t1.Add(32*time.Minute), threshold, 0, grace, true); r {
		t.Error("recovery alerted twice")
	}
}

// TestDisconnectStateFlap: rapid flapping after a recovery must again
// persist for the full threshold before alerting.
func TestDisconnectStateFlap(t *testing.T) {
	threshold := 5 * time.Minute
	t0 := time.Date(2026, 12, 11, 22, 0, 0, 0, time.Local)
	var s disconnectState
	s.observe(false, t0, threshold, 0, t0, true)
	if a, _, _ := s.observe(false, t0.Add(5*time.Minute), threshold, 0, t0, true); !a {
		t.Fatal("expected first alert")
	}
	s.observe(true, t0.Add(6*time.Minute), threshold, 0, t0, true)
	// Flap down/up every minute for 10 minutes: never alerts.
	for i := 0; i < 10; i++ {
		now := t0.Add(time.Duration(7+i) * time.Minute)
		if a, _, _ := s.observe(i%2 == 1, now, threshold, 0, t0, true); a {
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
	s.observe(false, t0, threshold, 0, graceUntil, true)
	// At t0+5min only 3.5min of post-grace downtime: no alert yet.
	if a, _, _ := s.observe(false, t0.Add(5*time.Minute), threshold, 0, graceUntil, true); a {
		t.Error("alerted counting grace-window downtime")
	}
	// At grace+threshold it alerts.
	if a, _, _ := s.observe(false, graceUntil.Add(threshold), threshold, 0, graceUntil, true); !a {
		t.Error("no alert at grace+threshold")
	}
}

// Long-outage reminder: fires once per reminder interval while the
// outage continues, never when reminder is 0, and stops at recovery.
func TestDisconnectReminder(t *testing.T) {
	threshold := 5 * time.Minute
	reminder := 30 * time.Minute
	t0 := time.Date(2026, 12, 16, 10, 0, 0, 0, time.UTC)
	var s disconnectState
	s.observe(false, t0, threshold, reminder, t0, true)
	if a, _, _ := s.observe(false, t0.Add(5*time.Minute), threshold, reminder, t0, true); !a {
		t.Fatal("outage alert expected at threshold")
	}
	if _, _, rem := s.observe(false, t0.Add(34*time.Minute), threshold, reminder, t0, true); rem {
		t.Fatal("reminder too early")
	}
	if _, _, rem := s.observe(false, t0.Add(35*time.Minute), threshold, reminder, t0, true); !rem {
		t.Fatal("reminder expected 30m after the alert")
	}
	if _, _, rem := s.observe(false, t0.Add(40*time.Minute), threshold, reminder, t0, true); rem {
		t.Fatal("reminder repeated inside its interval")
	}
	if _, r, _ := s.observe(true, t0.Add(50*time.Minute), threshold, reminder, t0, true); !r {
		t.Fatal("recovery expected")
	}

	// Reminder 0 = never (the default).
	var s2 disconnectState
	s2.observe(false, t0, threshold, 0, t0, true)
	s2.observe(false, t0.Add(5*time.Minute), threshold, 0, t0, true)
	if _, _, rem := s2.observe(false, t0.Add(24*time.Hour), threshold, 0, t0, true); rem {
		t.Fatal("reminder must never fire when disabled")
	}
}

// With alerts off the sentinel tracks but never consumes the alert:
// enabling alerts mid-outage still sends it.
func TestDisconnectAlertsOffTracksWithoutConsuming(t *testing.T) {
	threshold := 5 * time.Minute
	t0 := time.Date(2026, 12, 16, 10, 0, 0, 0, time.UTC)
	var s disconnectState
	s.observe(false, t0, threshold, 0, t0, false)
	if a, _, _ := s.observe(false, t0.Add(time.Hour), threshold, 0, t0, false); a {
		t.Fatal("no alert while alerts are off")
	}
	if s.alerted {
		t.Fatal("sentinel must not mark the outage alerted")
	}
	if a, _, _ := s.observe(false, t0.Add(time.Hour+time.Minute), threshold, 0, t0, true); !a {
		t.Fatal("enabling alerts mid-outage must send the alert")
	}
}

// Restored state: an alerted outage spanning a restart holds its
// recovery until the startup grace passes (the initial connect
// sequence must not fake a recovery), then sends it exactly once.
func TestDisconnectRestoredStateGrace(t *testing.T) {
	threshold := 5 * time.Minute
	t0 := time.Date(2026, 12, 16, 10, 0, 0, 0, time.UTC)
	grace := t0.Add(2 * time.Minute)
	s := disconnectState{
		downSince: t0.Add(-time.Hour), alerted: true, lastRemind: t0.Add(-time.Hour),
	}
	if _, r, _ := s.observe(true, t0.Add(time.Minute), threshold, 0, grace, true); r {
		t.Fatal("recovery must wait out the startup grace")
	}
	if !s.alerted {
		t.Fatal("restored state must survive the grace window")
	}
	if _, r, _ := s.observe(true, grace.Add(time.Second), threshold, 0, grace, true); !r {
		t.Fatal("recovery expected after grace")
	}
	// Still down after restart: no instant re-alert during grace.
	s2 := disconnectState{downSince: t0.Add(-time.Hour), alerted: true, lastRemind: t0.Add(-time.Hour)}
	if a, _, rem := s2.observe(false, t0.Add(time.Minute), threshold, 30*time.Minute, grace, true); a || rem {
		t.Fatal("no firing during startup grace for restored state")
	}
	if _, _, rem := s2.observe(false, grace.Add(time.Second), threshold, 30*time.Minute, grace, true); !rem {
		t.Fatal("overdue reminder expected after grace")
	}
}

// Outage state persists to disk and restores into a fresh process
// state; healthy sources are not stored.
func TestDisconnectStatePersistence(t *testing.T) {
	disconnectMu.Lock()
	oldStates, oldFile, oldPersisted := disconnectStates, disconnectStateFile, disconnectPersisted
	disconnectStates = map[string]*disconnectState{}
	disconnectPersisted = ""
	disconnectMu.Unlock()
	t.Cleanup(func() {
		disconnectMu.Lock()
		disconnectStates, disconnectStateFile, disconnectPersisted = oldStates, oldFile, oldPersisted
		disconnectMu.Unlock()
	})
	file := t.TempDir() + "/disconnect_state.json"
	SetDisconnectStateFile(file)

	t0 := time.Date(2026, 12, 16, 10, 0, 0, 0, time.UTC)
	disconnectMu.Lock()
	disconnectStates["frigate_api"] = &disconnectState{downSince: t0, alerted: true, lastRemind: t0}
	disconnectStates["mqtt"] = &disconnectState{}
	persistDisconnectStatesLocked()
	disconnectStates = map[string]*disconnectState{}
	disconnectMu.Unlock()

	SetDisconnectStateFile(file)
	disconnectMu.Lock()
	restored := disconnectStates["frigate_api"]
	_, mqttStored := disconnectStates["mqtt"]
	disconnectMu.Unlock()
	if restored == nil || !restored.alerted || !restored.downSince.Equal(t0) {
		t.Fatalf("restored = %+v, want alerted outage from %v", restored, t0)
	}
	if mqttStored {
		t.Fatal("healthy source must not be persisted")
	}
}
