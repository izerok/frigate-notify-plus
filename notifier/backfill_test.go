package notifier

import (
	"strings"
	"testing"
	"time"

	"github.com/izerok/frigate-notify-plus/models"
)

// A GenAI update swallowed by a timed mute explains itself: update,
// not sent, original unchanged — with the reason_code untouched.
func TestMutedGenAIUpdateExplainsItself(t *testing.T) {
	setupTwoWebhooks(t)
	setupMuteDir(t)
	ClearHistory()
	t.Cleanup(ClearHistory)
	resetRecapForTest()
	t.Cleanup(resetRecapForTest)
	if _, err := MuteCamera("front_door", 30); err != nil {
		t.Fatalf("MuteCamera: %v", err)
	}
	ev := models.Event{ID: "evt-upd", Camera: "front_door", Label: "person"}
	ev.Extra.ReviewID = "rev-upd"
	ev.Extra.IsGenAIUpdate = true
	SendAlert([]models.Event{ev})
	entry := waitLedgerEntry(t, "muted update", func(e HistoryEntry) bool {
		return e.ReviewID == "rev-upd"
	})
	if entry.ReasonCode != ReasonMutedCamera {
		t.Errorf("reason = %q, want %q (unchanged)", entry.ReasonCode, ReasonMutedCamera)
	}
	if entry.DetailCode != "muted_update" || entry.DetailArgs["scope"] != "camera" {
		t.Errorf("detail_code/args = %q %v, want muted_update/camera", entry.DetailCode, entry.DetailArgs)
	}
	if !strings.Contains(entry.Detail, "原消息保持不变") {
		t.Errorf("detail = %q, want the original-unchanged sentence", entry.Detail)
	}
	// The recap bucket counted the swallowed update separately.
	recapMu.Lock()
	b := recapBuckets["camera:front_door"]
	recapMu.Unlock()
	if b == nil || b.UpdateCount != 1 || b.Count != 0 {
		t.Errorf("recap bucket = %+v, want UpdateCount=1 Count=0", b)
	}
}

// Recap counts held updates beside held alerts and says so.
func TestRecapCountsHeldUpdates(t *testing.T) {
	hits := recapSetup(t, true)
	alert := mutedEntry("rev-a1", "front_door", ReasonMutedGlobal, "")
	prependHistory(alert)
	upd := mutedEntry("rev-a1", "front_door", ReasonMutedGlobal, "Critical")
	upd.Kind = KindGenAIUpdate
	upd.IsGenAIUpdate = true
	prependHistory(upd)
	prependHistory(upd) // repeat update: counted once
	flushRecapScope("global")
	if hits.Load() != 1 {
		t.Fatalf("recap hits = %d, want 1", hits.Load())
	}
	entry := waitLedgerEntry(t, "recap", func(e HistoryEntry) bool { return e.Kind == KindSilenceRecap })
	if entry.DetailArgs["count"] != "1" || entry.DetailArgs["update_count"] != "1" {
		t.Errorf("recap args = %v, want count=1 update_count=1", entry.DetailArgs)
	}
	if !strings.Contains(entry.Detail, "另有 1 条") {
		t.Errorf("recap detail = %q, want held-update sentence", entry.Detail)
	}
}

// Only updates held: the recap still fires (Count=0 is not empty).
func TestRecapUpdatesOnlyStillFlushes(t *testing.T) {
	hits := recapSetup(t, true)
	upd := mutedEntry("rev-u1", "garage", ReasonMutedCamera, "")
	upd.Kind = KindGenAIUpdate
	upd.IsGenAIUpdate = true
	prependHistory(upd)
	flushRecapScope("camera:garage")
	if hits.Load() != 1 {
		t.Fatalf("updates-only recap hits = %d, want 1", hits.Load())
	}
}

// Backfill dedupe keys off the ledger; empty results stay silent.
func TestBackfillLedgerDedupeAndResult(t *testing.T) {
	gateSetup(t)
	ClearHistory()
	t.Cleanup(ClearHistory)
	if ReviewKnown("rev-x") {
		t.Fatal("unknown review reported known")
	}
	prependHistory(mutedEntry("rev-x", "front_door", ReasonMutedGlobal, ""))
	if !ReviewKnown("rev-x") {
		t.Fatal("ledger review not known")
	}
	before := len(History())
	RecordBackfillResult(BackfillStatus{Enabled: true, LastCheckAt: time.Now()})
	if len(History()) != before {
		t.Fatal("empty backfill result wrote a ledger entry")
	}
	RecordBackfillResult(BackfillStatus{Enabled: true, LastCheckAt: time.Now(),
		DownMinutes: 23, Recovered: 3, Skipped: 2, Expired: 1})
	entry := waitLedgerEntry(t, "backfill result", func(e HistoryEntry) bool {
		return e.DetailCode == "mqtt_backfill"
	})
	if entry.DetailArgs["recovered"] != "3" || entry.DetailArgs["skipped"] != "2" ||
		entry.DetailArgs["expired"] != "1" || !entry.Backfill {
		t.Errorf("backfill entry = %+v args=%v", entry, entry.DetailArgs)
	}
	if !strings.Contains(entry.Detail, "补回处理 3 条") {
		t.Errorf("detail = %q", entry.Detail)
	}
	if got := GetBackfillStatus(); got.Recovered != 3 || got.DownMinutes != 23 {
		t.Errorf("status snapshot = %+v", got)
	}
}

func TestBackfillResultTextLanguages(t *testing.T) {
	st := BackfillStatus{DownMinutes: 5, Recovered: 1, Skipped: 1, Expired: 1, Overflow: 2}
	if en := backfillResultText("en", st); hasCJK(en) {
		t.Errorf("en backfill text has CJK: %q", en)
	}
	if zh := backfillResultText("zh", st); !strings.Contains(zh, "过期未补 1 条") {
		t.Errorf("zh backfill text = %q", zh)
	}
}

// Overflow reviews land in the ledger one by one (r20 B3), so the
// summary's "see them in the ledger" is true and the recorded
// count matches the overflow count.
func TestBackfillOverflowRecordedInLedger(t *testing.T) {
	ClearHistory()
	t.Cleanup(ClearHistory)
	start := time.Now().Add(-20 * time.Minute)
	mk := func(id, camera string, mins int) models.Review {
		var r models.Review
		r.ID = id
		r.Camera = camera
		r.StartTime = float64(start.Add(time.Duration(mins) * time.Minute).Unix())
		r.Data.Objects = []string{"person"}
		r.Data.Zones = []string{"driveway"}
		return r
	}
	reviews := []models.Review{mk("ov-1", "front_door", 0), mk("ov-2", "garage", 5)}
	if got := RecordBackfillOverflowReviews(reviews); got != 2 {
		t.Fatalf("recorded=%d, want 2", got)
	}
	for _, r := range reviews {
		if !ReviewKnown(r.ID) {
			t.Fatalf("overflow review %s not in ledger", r.ID)
		}
	}
	n := 0
	for _, e := range History() {
		if e.ReasonCode != ReasonBackfillOverflow {
			continue
		}
		n++
		if e.Decision != DecisionSuppressed || !e.Backfill || e.DetailCode != "backfill_overflow_entry" {
			t.Errorf("overflow entry = %+v", e)
		}
		if e.DetailArgs["started_at"] == "" || e.DetailArgs["camera"] != e.Camera {
			t.Errorf("overflow args = %v", e.DetailArgs)
		}
	}
	if n != 2 {
		t.Fatalf("overflow ledger entries=%d, want 2", n)
	}
}
