package notifier

import (
	"net/http"
	"net/http/httptest"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
)

// recapSetup: gateSetup (one enabled webhook to a test server is
// replaced by a counting one), recap buckets cleared, recap on.
func recapSetup(t *testing.T, enabled bool) *atomic.Int32 {
	t.Helper()
	gateSetup(t)
	resetRecapForTest()
	t.Cleanup(resetRecapForTest)
	var hits atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		hits.Add(1)
		w.WriteHeader(http.StatusOK)
	}))
	t.Cleanup(srv.Close)
	config.ConfigData.Alerts.Webhook[0].Server = srv.URL
	config.ConfigData.Alerts.General.SilenceRecap.Enabled = models.BoolPtr(enabled)
	config.ConfigData.Alerts.General.Cooldown = 0
	return &hits
}

func mutedEntry(reviewID, camera, reason, threat string) HistoryEntry {
	e := baseEntry(ledgerEvent(reviewID))
	e.Camera = camera
	e.Kind = KindAlert
	e.Decision = DecisionSuppressed
	e.ReasonCode = reason
	e.GenAIThreat = threat
	e.Time = time.Now()
	return e
}

func TestRecapAccumulatesAndFlushesOnce(t *testing.T) {
	hits := recapSetup(t, true)
	prependHistory(mutedEntry("rev-r1", "front_door", ReasonMutedGlobal, "Suspicious"))
	prependHistory(mutedEntry("rev-r2", "garage", ReasonMutedGlobal, "Critical"))
	prependHistory(mutedEntry("rev-r1", "front_door", ReasonMutedGlobal, "Suspicious")) // repeat: counted once
	flushRecapScope("global")
	if hits.Load() != 1 {
		t.Fatalf("recap hits = %d, want exactly 1", hits.Load())
	}
	entry := waitLedgerEntry(t, "recap entry", func(e HistoryEntry) bool {
		return e.Kind == KindSilenceRecap
	})
	if entry.Decision != DecisionSent {
		t.Fatalf("recap decision = %s, want sent (%+v)", entry.Decision, entry)
	}
	if entry.DetailArgs["count"] != "2" || entry.DetailArgs["max_threat"] != "2" {
		t.Errorf("recap args = %v, want count=2 max_threat=2", entry.DetailArgs)
	}
	if !strings.Contains(entry.Detail, "2") {
		t.Errorf("recap detail = %q, want the held count", entry.Detail)
	}
	// Second flush with nothing held sends nothing.
	flushRecapScope("global")
	if hits.Load() != 1 {
		t.Fatalf("empty flush sent (hits=%d)", hits.Load())
	}
}

func TestRecapDisabledDiscards(t *testing.T) {
	hits := recapSetup(t, false)
	prependHistory(mutedEntry("rev-r3", "front_door", ReasonMutedCamera, ""))
	flushRecapScope("camera:front_door")
	if hits.Load() != 0 {
		t.Fatalf("disabled recap sent (hits=%d)", hits.Load())
	}
	for _, e := range History() {
		if e.Kind == KindSilenceRecap {
			t.Fatalf("disabled recap left a ledger entry: %+v", e)
		}
	}
}

func TestRecapTextLanguages(t *testing.T) {
	b := &recapBucket{Scope: "quiet", Count: 3, MaxThreat: 1, ThreatSeen: true,
		First:   time.Date(2026, 12, 16, 23, 0, 0, 0, time.Local),
		Last:    time.Date(2026, 12, 17, 6, 30, 0, 0, time.Local),
		Cameras: map[string]bool{"front_door": true}, Labels: map[string]bool{"person": true}}
	_, zh := recapText(b, "zh")
	if !strings.Contains(zh, "3") || !strings.Contains(zh, "可疑") || !strings.Contains(zh, "front_door") {
		t.Errorf("zh recap = %q", zh)
	}
	title, en := recapText(b, "en")
	if hasCJK(title) || hasCJK(en) {
		t.Errorf("en recap contains CJK: %q / %q", title, en)
	}
	if !strings.Contains(en, "3") || !strings.Contains(en, "Suspicious") {
		t.Errorf("en recap = %q", en)
	}
}

func TestQuietHoursActive(t *testing.T) {
	q := models.Quiet{Start: "23:00", End: "07:00"}
	at := func(h, m int) time.Time { return time.Date(2026, 12, 16, h, m, 0, 0, time.Local) }
	if !quietHoursActive(at(23, 30), q) || !quietHoursActive(at(6, 59), q) {
		t.Error("overnight quiet should be active at 23:30 and 06:59")
	}
	if quietHoursActive(at(7, 0), q) || quietHoursActive(at(12, 0), q) {
		t.Error("quiet should end at 07:00")
	}
	if quietHoursActive(at(23, 30), models.Quiet{}) {
		t.Error("empty quiet window is never active")
	}
}

func TestRecapTickFlushesExpiredMute(t *testing.T) {
	hits := recapSetup(t, true)
	// Bucket held during a global mute that has since expired:
	// GlobalMuted() is false, so the tick flushes it.
	prependHistory(mutedEntry("rev-r4", "front_door", ReasonMutedGlobal, ""))
	recapTick(time.Now())
	if hits.Load() != 1 {
		t.Fatalf("tick flush hits = %d, want 1", hits.Load())
	}
}
