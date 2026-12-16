package notifier

import (
	"testing"
	"time"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
)

func incidentSettings() models.General {
	return models.General{IncidentGrouping: models.IncidentGrouping{
		Enabled: models.BoolPtr(true), WindowSeconds: models.IntPtr(180)}}
}

// reasonOf finds the ledger reason for one event id. Entry order is
// not a safe oracle: suppressed entries record synchronously while
// sent entries record after async delivery.
func reasonOf(eventID string) string {
	for _, e := range History() {
		if e.EventID == eventID {
			return e.ReasonCode
		}
	}
	return "<missing>"
}

// Core walk-through: A rings (pending -> active), B and C fold, a
// second A is left to visit merge (not folded, not counted), and the
// quiet flush owes exactly one summary with the full chain.
func TestIncidentCoreWalkThrough(t *testing.T) {
	base := time.Date(2026, 12, 16, 12, 0, 0, 0, time.UTC)
	gen := incidentSettings()
	var core incidentCore
	v := core.step("front_door", "person", gen, base)
	if v.action != incidentCandidate {
		t.Fatalf("first ring action=%v, want candidate", v.action)
	}
	core.activate(v.id, []string{"webhook#0"})
	if v := core.step("side_yard", "person", gen, base.Add(time.Minute)); v.action != incidentFold || v.merged != 1 {
		t.Fatalf("side_yard verdict=%+v, want fold merged=1", v)
	}
	if v := core.step("front_door", "person", gen, base.Add(2*time.Minute)); v.action != incidentNone {
		t.Fatalf("second front_door action=%v, want none (visit merge owns it)", v.action)
	}
	if v := core.step("back_yard", "person", gen, base.Add(3*time.Minute)); v.action != incidentFold || v.merged != 2 {
		t.Fatalf("back_yard verdict=%+v, want fold merged=2", v)
	}
	done := core.flushExpired(base.Add(3*time.Minute + 181*time.Second))
	if len(done) != 1 {
		t.Fatalf("summaries=%d, want 1", len(done))
	}
	s := done[0]
	if s.merged != 2 || len(s.cameras) != 3 || s.cameras[0] != "front_door" ||
		s.cameras[1] != "side_yard" || s.cameras[2] != "back_yard" {
		t.Fatalf("summary state=%+v, want merged=2 chain front->side->back", s)
	}
	if len(s.targets) != 1 || s.targets[0] != "webhook#0" {
		t.Fatalf("summary targets=%v, want first ring's [webhook#0]", s.targets)
	}
}

// A pending incident folds nothing: if the first ring is swallowed
// downstream and cancelled, the next alert re-competes as first ring
// instead of the whole walk folding into silence.
func TestIncidentPendingCancelRecompetes(t *testing.T) {
	base := time.Date(2026, 12, 16, 12, 0, 0, 0, time.UTC)
	gen := incidentSettings()
	var core incidentCore
	v := core.step("front_door", "person", gen, base)
	if v.action != incidentCandidate {
		t.Fatalf("first action=%v", v.action)
	}
	// Rival arrives while pending: passes through, never folds.
	if v2 := core.step("side_yard", "person", gen, base.Add(time.Second)); v2.action != incidentNone {
		t.Fatalf("pending rival action=%v, want none", v2.action)
	}
	core.cancel(v.id)
	v3 := core.step("side_yard", "person", gen, base.Add(2*time.Second))
	if v3.action != incidentCandidate {
		t.Fatalf("after cancel action=%v, want candidate", v3.action)
	}
	core.activate(v3.id, []string{"webhook#0"})
	if v4 := core.step("back_yard", "person", gen, base.Add(time.Minute)); v4.action != incidentFold {
		t.Fatalf("fold after re-compete action=%v, want fold", v4.action)
	}
}

// Sliding window + 15-minute cap: folds keep extending the quiet
// window, but the cap closes the incident however busy it stays.
func TestIncidentWindowAndCap(t *testing.T) {
	base := time.Date(2026, 12, 16, 12, 0, 0, 0, time.UTC)
	gen := incidentSettings() // 180s window
	var core incidentCore
	v := core.step("a", "person", gen, base)
	core.activate(v.id, nil)
	// Fold every 2 minutes on fresh cameras: window never lapses.
	for i := 1; i <= 7; i++ {
		cam := string(rune('a' + i))
		if fv := core.step(cam, "person", gen, base.Add(time.Duration(i*2)*time.Minute)); fv.action != incidentFold {
			t.Fatalf("fold %d at +%dm action=%v", i, i*2, fv.action)
		}
	}
	// At +16m the cap has passed: this alert closes the old incident
	// (summary owed) and opens a new one as candidate.
	nv := core.step("z", "person", gen, base.Add(16*time.Minute))
	if nv.action != incidentCandidate || nv.closed == nil || nv.closed.merged != 7 {
		t.Fatalf("cap verdict=%+v closed=%+v, want candidate + closed merged=7", nv, nv.closed)
	}
}

// Live gate order: grouping on + global cooldown 60s. The cross-camera
// repeat folds (ledger incident_merged) instead of being blind-swallowed
// as cooldown, and the folded repeat consumes no cooldown slot.
func TestIncidentGateBeforeCooldown(t *testing.T) {
	posts := gateSetup(t)
	incidentGroup.reset()
	t.Cleanup(func() { incidentGroup.reset() })
	config.ConfigData.Alerts.General.IncidentGrouping = models.IncidentGrouping{
		Enabled: models.BoolPtr(true), WindowSeconds: models.IntPtr(180)}
	config.ConfigData.Alerts.General.VisitMerge = "off"

	sendAlert([]models.Event{{Camera: "front_door", Label: "person", ID: "inc-1"}}, sendOptions{})
	waitPosts(t, posts, 1)
	slotAfterFirst := notificationCooldown.lastGlobal

	sendAlert([]models.Event{{Camera: "side_yard", Label: "person", ID: "inc-2"}}, sendOptions{})
	drainPosts(t, posts)
	if got := reasonOf("inc-2"); got != ReasonIncidentMerged {
		t.Fatalf("inc-2 reason=%q, want incident_merged", got)
	}
	for _, e := range History() {
		if e.EventID == "inc-2" && e.ReasonArgs["chain"] != "front_door → side_yard" {
			t.Fatalf("chain arg=%q", e.ReasonArgs["chain"])
		}
	}
	if !notificationCooldown.lastGlobal.Equal(slotAfterFirst) {
		t.Fatal("folded repeat consumed a cooldown slot")
	}
	// Same camera again: not folded by grouping; cooldown owns it.
	sendAlert([]models.Event{{Camera: "front_door", Label: "person", ID: "inc-3"}}, sendOptions{})
	drainPosts(t, posts)
	if got := reasonOf("inc-3"); got != ReasonCooldown {
		t.Fatalf("same-camera repeat reason=%q, want cooldown", got)
	}
}

// First ring swallowed by the hourly cap: the pending incident is
// cancelled, so the next camera's alert is judged on its own instead
// of folding into a silent incident.
func TestIncidentFirstRingSwallowedCancels(t *testing.T) {
	posts := gateSetup(t)
	incidentGroup.reset()
	t.Cleanup(func() { incidentGroup.reset() })
	config.ConfigData.Alerts.General.Cooldown = 0
	config.ConfigData.Alerts.General.VisitMerge = "off"
	config.ConfigData.Alerts.General.MaxNotificationsPerHour = 1
	config.ConfigData.Alerts.General.IncidentGrouping = models.IncidentGrouping{
		Enabled: models.BoolPtr(true), WindowSeconds: models.IntPtr(180)}

	// A car alert (not a grouping label) eats the hourly slot.
	sendAlert([]models.Event{{Camera: "front_door", Label: "car", ID: "inc-cap-0"}}, sendOptions{})
	waitPosts(t, posts, 1)
	// Person first ring hits the cap: pending incident must cancel.
	sendAlert([]models.Event{{Camera: "front_door", Label: "person", ID: "inc-cap-1"}}, sendOptions{})
	drainPosts(t, posts)
	if got := reasonOf("inc-cap-1"); got != ReasonHourlyCap {
		t.Fatalf("first ring reason=%q, want hourly_cap", got)
	}
	// Next camera: also cap (not incident_merged) — proof it did not
	// fold into the cancelled incident.
	sendAlert([]models.Event{{Camera: "side_yard", Label: "person", ID: "inc-cap-2"}}, sendOptions{})
	drainPosts(t, posts)
	if got := reasonOf("inc-cap-2"); got != ReasonHourlyCap {
		t.Fatalf("second camera reason=%q, want hourly_cap (not folded)", got)
	}
}

// The wart fix: a same-camera repeat folded by visit merge hands its
// global cooldown slot back, so another camera's genuine first ring
// inside the cooldown window still rings.
func TestVisitFoldReleasesCooldownSlot(t *testing.T) {
	posts := gateSetup(t)
	incidentGroup.reset()
	t.Cleanup(func() { incidentGroup.reset() })
	// gateSetup config: cooldown 60, visit merge unset+cooldown=legacy
	// (off); choose balanced explicitly so both gates stack.
	config.ConfigData.Alerts.General.VisitMerge = "balanced"

	sendAlert([]models.Event{{Camera: "front_door", Label: "person", ID: "wart-1"}}, sendOptions{})
	waitPosts(t, posts, 1)
	// Backdate the cooldown stamp so the repeat passes cooldown and
	// reaches visit merge (which folds it) — then the slot it stamped
	// must be handed back to the backdated value.
	notificationCooldown.mu.Lock()
	notificationCooldown.lastGlobal = time.Now().Add(-2 * time.Minute)
	notificationCooldown.lastCamera["front_door"] = time.Now().Add(-2 * time.Minute)
	notificationCooldown.mu.Unlock()
	sendAlert([]models.Event{{Camera: "front_door", Label: "person", ID: "wart-2"}}, sendOptions{})
	drainPosts(t, posts)
	if got := reasonOf("wart-2"); got != ReasonVisitMerged {
		t.Fatalf("repeat reason=%q, want visit_merged", got)
	}
	// Another camera right after: rings, because the folded repeat did
	// not occupy the global slot.
	sendAlert([]models.Event{{Camera: "garage", Label: "person", ID: "wart-3"}}, sendOptions{})
	waitPosts(t, posts, 1)
}

// Grouping off (the default): no incident gate is recorded and the
// cross-camera repeat is judged exactly as before (cooldown).
func TestIncidentOffLedgerUnchanged(t *testing.T) {
	posts := gateSetup(t)
	incidentGroup.reset()
	t.Cleanup(func() { incidentGroup.reset() })
	sendAlert([]models.Event{{Camera: "front_door", Label: "person", ID: "off-1"}}, sendOptions{})
	waitPosts(t, posts, 1)
	sendAlert([]models.Event{{Camera: "side_yard", Label: "person", ID: "off-2"}}, sendOptions{})
	drainPosts(t, posts)
	if got := reasonOf("off-2"); got != ReasonCooldown {
		t.Fatalf("reason=%q, want cooldown", got)
	}
	var h HistoryEntry
	for _, e := range History() {
		if e.EventID == "off-2" {
			h = e
		}
	}
	for _, g := range h.Gates {
		if g.Gate == "incident_group" {
			t.Fatal("incident gate recorded while grouping is off")
		}
	}
}
