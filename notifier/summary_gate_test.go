package notifier

import (
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/controls"
)

// setGlobalMuteForTest sets the all-camera timed mute directly (no
// unmute goroutine, no recap flush side effect) and restores it.
func setGlobalMuteForTest(t *testing.T, until time.Time) {
	t.Helper()
	muteMu.Lock()
	orig, origReason := globalMute, globalMuteReason
	globalMute, globalMuteReason = until, ""
	muteMu.Unlock()
	t.Cleanup(func() {
		muteMu.Lock()
		globalMute, globalMuteReason = orig, origReason
		muteMu.Unlock()
	})
}

func setCameraMuteForTest(t *testing.T, camera string, until time.Time) {
	t.Helper()
	muteMu.Lock()
	if mutes == nil {
		mutes = map[string]time.Time{}
	}
	orig, had := mutes[camera]
	mutes[camera] = until
	muteMu.Unlock()
	t.Cleanup(func() {
		muteMu.Lock()
		if had {
			mutes[camera] = orig
		} else {
			delete(mutes, camera)
		}
		muteMu.Unlock()
	})
}

func quietCoveringNow() (start, end string) {
	now := time.Now()
	return now.Add(-time.Hour).Format("15:04"), now.Add(time.Hour).Format("15:04")
}

func incidentFixture() *incidentState {
	now := time.Now()
	return &incidentState{
		id: "inc-test", label: "person", first: now.Add(-5 * time.Minute),
		last: now.Add(-time.Minute), cameras: []string{"front_door", "side_yard"},
		merged: 1, active: true, targets: []string{"webhook#0"},
	}
}

func visitFixture() *visitState {
	now := time.Now()
	return &visitState{camera: "front_door", label: "person",
		first: now.Add(-6 * time.Minute), last: now.Add(-time.Minute), merged: 2}
}

func lastLedgerEntry(t *testing.T, match func(HistoryEntry) bool) HistoryEntry {
	t.Helper()
	for _, e := range History() {
		if match(e) {
			return e
		}
	}
	t.Fatalf("no ledger entry matched; history=%+v", History())
	return HistoryEntry{}
}

// A timed all-camera mute started after the first ring holds back
// every summary class: incident, visit and backfill overflow ring
// zero times, and each ledger entry names the mute.
func TestSummaryGateGlobalMuteHoldsAllSummaries(t *testing.T) {
	posts := gateSetup(t)
	setupMuteDir(t)
	setGlobalMuteForTest(t, time.Now().Add(time.Hour))

	dispatchIncidentSummary(incidentFixture())
	dispatchVisitSummary(visitFixture())
	SendBackfillOverflowSummary(3, []string{"garage"})

	if len(posts) != 0 {
		t.Fatalf("summaries rang during global mute: %d posts", len(posts))
	}
	for _, labelCode := range []string{"incident_summary", "visit_summary"} {
		e := lastLedgerEntry(t, func(e HistoryEntry) bool {
			return e.DetailArgs["label_code"] == labelCode
		})
		if e.Decision != DecisionSuppressed || e.ReasonCode != ReasonMutedGlobal ||
			e.DetailArgs["drop_reason"] != ReasonMutedGlobal || e.DetailArgs["muted_until"] == "" {
			t.Errorf("%s entry = %+v args=%v, want suppressed muted_global with until", labelCode, e, e.DetailArgs)
		}
	}
	e := lastLedgerEntry(t, func(e HistoryEntry) bool { return e.DetailCode == "mqtt_backfill_overflow" })
	if e.ReasonCode != ReasonMutedGlobal || e.DetailArgs["drop_reason"] != ReasonMutedGlobal {
		t.Errorf("backfill overflow entry = %+v args=%v, want muted_global", e, e.DetailArgs)
	}
}

// Quiet hours hold summaries exactly as they hold new events.
func TestSummaryGateQuietHoursHoldSummaries(t *testing.T) {
	posts := gateSetup(t)
	setupMuteDir(t)
	start, end := quietCoveringNow()
	config.ConfigData.Alerts.Quiet.Start, config.ConfigData.Alerts.Quiet.End = start, end

	dispatchIncidentSummary(incidentFixture())
	dispatchVisitSummary(visitFixture())
	SendBackfillOverflowSummary(2, []string{"garage"})

	if len(posts) != 0 {
		t.Fatalf("summaries rang during quiet hours: %d posts", len(posts))
	}
	for _, e := range History() {
		if e.ReasonCode != ReasonQuietGlobal {
			t.Errorf("entry reason = %q, want quiet_global (%+v)", e.ReasonCode, e)
		}
	}
	if len(History()) != 3 {
		t.Fatalf("ledger entries = %d, want 3 held summaries", len(History()))
	}
}

// A per-camera mute holds that camera's visit summary; an incident
// summary rings while any chain camera is unmuted and is held only
// when every chain camera is muted.
func TestSummaryGateCameraMuteScope(t *testing.T) {
	posts := gateSetup(t)
	setupMuteDir(t)
	setCameraMuteForTest(t, "front_door", time.Now().Add(time.Hour))

	dispatchVisitSummary(visitFixture())
	if len(posts) != 0 {
		t.Fatalf("visit summary rang during camera mute: %d posts", len(posts))
	}
	e := lastLedgerEntry(t, func(e HistoryEntry) bool {
		return e.DetailArgs["label_code"] == "visit_summary"
	})
	if e.ReasonCode != ReasonMutedCamera {
		t.Errorf("visit entry reason = %q, want muted_camera", e.ReasonCode)
	}

	dispatchIncidentSummary(incidentFixture()) // side_yard unmuted
	if len(posts) != 1 {
		t.Fatalf("incident summary with one unmuted camera posts = %d, want 1", len(posts))
	}

	setCameraMuteForTest(t, "side_yard", time.Now().Add(time.Hour))
	dispatchIncidentSummary(incidentFixture())
	if len(posts) != 1 {
		t.Fatalf("incident summary rang with every camera muted: %d posts", len(posts))
	}
	e = lastLedgerEntry(t, func(e HistoryEntry) bool {
		return e.DetailArgs["label_code"] == "incident_summary" && e.Decision == DecisionSuppressed
	})
	if e.ReasonCode != ReasonMutedCamera {
		t.Errorf("incident entry reason = %q, want muted_camera", e.ReasonCode)
	}
}

// The global switch is the first summary-gate layer: turning every
// notification off after the first ring holds back incident, visit
// and backfill-overflow summaries exactly like a timed mute, and the
// ledger names the switch (global_switch_off), not a mute.
func TestSummaryGateGlobalSwitchOffHoldsSummaries(t *testing.T) {
	posts := gateSetup(t)
	setupMuteDir(t)
	if _, err := controls.SetSwitch("global", false, controls.SourceAPI); err != nil {
		t.Fatal(err)
	}

	dispatchIncidentSummary(incidentFixture())
	dispatchVisitSummary(visitFixture())
	SendBackfillOverflowSummary(3, []string{"garage"})

	if len(posts) != 0 {
		t.Fatalf("summaries rang with the global switch off: %d posts", len(posts))
	}
	if len(History()) != 3 {
		t.Fatalf("ledger entries = %d, want 3 held summaries", len(History()))
	}
	for _, e := range History() {
		if e.Decision != DecisionSuppressed || e.ReasonCode != ReasonGlobalSwitchOff ||
			e.DetailArgs["drop_reason"] != ReasonGlobalSwitchOff {
			t.Errorf("entry = %+v args=%v, want suppressed global_switch_off", e, e.DetailArgs)
		}
	}
}

// A recap held by the global switch keeps its bucket (the count is
// not eaten) and rings once the switch comes back on.
func TestRecapHeldByGlobalSwitchOffKeepsBucket(t *testing.T) {
	hits := recapSetup(t, true)
	setupMuteDir(t)
	prependHistory(mutedEntry("rev-g1", "front_door", ReasonMutedGlobal, ""))
	prependHistory(mutedEntry("rev-g2", "garage", ReasonMutedGlobal, ""))
	if _, err := controls.SetSwitch("global", false, controls.SourceAPI); err != nil {
		t.Fatal(err)
	}

	flushRecapScope("global")
	if hits.Load() != 0 {
		t.Fatalf("recap rang with the global switch off: %d hits", hits.Load())
	}
	recapMu.Lock()
	b := recapBuckets["global"]
	recapMu.Unlock()
	if b == nil || b.Count != 2 || b.BlockedReason != ReasonGlobalSwitchOff {
		t.Fatalf("bucket = %+v, want count 2 held by global_switch_off", b)
	}

	if _, err := controls.SetSwitch("global", true, controls.SourceAPI); err != nil {
		t.Fatal(err)
	}
	flushRecapScope("global")
	if hits.Load() != 1 {
		t.Fatalf("recap after switch back on hits = %d, want 1", hits.Load())
	}
}

// Without any silence the summaries still ring (the gate changes
// nothing on the happy path).
func TestSummaryGateOpenStillRings(t *testing.T) {
	posts := gateSetup(t)
	setupMuteDir(t)
	dispatchVisitSummary(visitFixture())
	SendBackfillOverflowSummary(1, []string{"garage"})
	if len(posts) != 2 {
		t.Fatalf("posts = %d, want visit + backfill summaries", len(posts))
	}
}

// Recap held by another silence layer keeps its bucket and count,
// records the hold once, and rings when the layer clears.
func TestRecapHeldByQuietKeepsBucketAndRetries(t *testing.T) {
	hits := recapSetup(t, true)
	setupMuteDir(t)
	prependHistory(mutedEntry("rev-q1", "front_door", ReasonMutedGlobal, ""))
	prependHistory(mutedEntry("rev-q2", "garage", ReasonMutedGlobal, "Critical"))

	start, end := quietCoveringNow()
	config.ConfigData.Alerts.Quiet.Start, config.ConfigData.Alerts.Quiet.End = start, end
	flushRecapScope("global")
	flushRecapScope("global") // retry tick: no second ledger entry
	if hits.Load() != 0 {
		t.Fatalf("recap rang during quiet hours: %d hits", hits.Load())
	}
	recapMu.Lock()
	b := recapBuckets["global"]
	recapMu.Unlock()
	if b == nil || b.Count != 2 {
		t.Fatalf("bucket after hold = %+v, want count 2 kept", b)
	}
	held := 0
	for _, e := range History() {
		if e.Kind == KindSilenceRecap && e.Decision == DecisionSuppressed {
			held++
			if e.ReasonCode != ReasonQuietGlobal || e.DetailArgs["drop_reason"] != ReasonQuietGlobal {
				t.Errorf("held recap entry = %+v args=%v, want quiet_global", e, e.DetailArgs)
			}
		}
	}
	if held != 1 {
		t.Fatalf("held recap ledger entries = %d, want exactly 1", held)
	}

	config.ConfigData.Alerts.Quiet.Start, config.ConfigData.Alerts.Quiet.End = "", ""
	flushRecapScope("global")
	if hits.Load() != 1 {
		t.Fatalf("recap after quiet ended hits = %d, want 1", hits.Load())
	}
	recapMu.Lock()
	b = recapBuckets["global"]
	recapMu.Unlock()
	if b != nil {
		t.Fatalf("bucket after send = %+v, want gone", b)
	}
	e := lastLedgerEntry(t, func(e HistoryEntry) bool {
		return e.Kind == KindSilenceRecap && e.Decision == DecisionSent
	})
	if e.DetailArgs["count"] != "2" {
		t.Errorf("sent recap count = %q, want 2 (nothing lost)", e.DetailArgs["count"])
	}
}

// A camera recap held by the all-camera mute is kept, not swallowed.
func TestRecapCameraHeldByGlobalMuteKeepsBucket(t *testing.T) {
	hits := recapSetup(t, true)
	setupMuteDir(t)
	prependHistory(mutedEntry("rev-c1", "front_door", ReasonMutedCamera, ""))
	setGlobalMuteForTest(t, time.Now().Add(time.Hour))

	flushRecapScope("camera:front_door")
	if hits.Load() != 0 {
		t.Fatalf("camera recap broke global mute: %d hits", hits.Load())
	}
	recapMu.Lock()
	b := recapBuckets["camera:front_door"]
	recapMu.Unlock()
	if b == nil || b.Count != 1 || b.BlockedReason != ReasonMutedGlobal {
		t.Fatalf("bucket = %+v, want count 1 held by muted_global", b)
	}

	setGlobalMuteForTest(t, time.Time{})
	flushRecapScope("camera:front_door")
	if hits.Load() != 1 {
		t.Fatalf("camera recap after mute cleared hits = %d, want 1", hits.Load())
	}
}

// The hourly cap holds the recap in its bucket instead of eating
// the count; retrying does not consume cap slots.
func TestRecapHeldByHourlyCapKeepsBucket(t *testing.T) {
	hits := recapSetup(t, true)
	setupMuteDir(t)
	prependHistory(mutedEntry("rev-h1", "front_door", ReasonMutedGlobal, ""))
	config.ConfigData.Alerts.General.MaxNotificationsPerHour = 1
	if !hourlyCap.allow(1) {
		t.Fatal("cap reservation failed")
	}
	flushRecapScope("global")
	flushRecapScope("global")
	if hits.Load() != 0 {
		t.Fatalf("recap rang past hourly cap: %d hits", hits.Load())
	}
	recapMu.Lock()
	b := recapBuckets["global"]
	recapMu.Unlock()
	if b == nil || b.Count != 1 {
		t.Fatalf("bucket = %+v, want count 1 kept", b)
	}
	hourlyCap.reset()
	flushRecapScope("global")
	if hits.Load() != 1 {
		t.Fatalf("recap after cap cleared hits = %d, want 1", hits.Load())
	}
}

// State files holding household activity are 0600: recap buckets
// (atomic replace) and the delivery queue.
func TestStateFilesAre0600(t *testing.T) {
	recapSetup(t, true)
	prependHistory(mutedEntry("rev-p1", "front_door", ReasonMutedGlobal, ""))
	info, err := os.Stat(recapFilePath())
	if err != nil {
		t.Fatalf("recap state file: %v", err)
	}
	if info.Mode().Perm() != 0o600 {
		t.Errorf("recap state mode = %v, want 0600", info.Mode().Perm())
	}
	if _, err := os.Stat(recapFilePath() + ".tmp"); !os.IsNotExist(err) {
		t.Errorf("recap tmp file left behind: %v", err)
	}

	dir := t.TempDir()
	deliveryQueueMu.Lock()
	origFile, origQueue := deliveryQueueFile, deliveryQueue
	deliveryQueueFile = filepath.Join(dir, "delivery_queue.json")
	deliveryQueue = nil
	persistDeliveryQueueLocked()
	deliveryQueueFile, deliveryQueue = origFile, origQueue
	deliveryQueueMu.Unlock()
	info, err = os.Stat(filepath.Join(dir, "delivery_queue.json"))
	if err != nil {
		t.Fatalf("delivery queue state file: %v", err)
	}
	if info.Mode().Perm() != 0o600 {
		t.Errorf("delivery queue state mode = %v, want 0600", info.Mode().Perm())
	}
}
