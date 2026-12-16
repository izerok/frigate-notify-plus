package events

import (
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
	"github.com/izerok/frigate-notify-plus/notifier"
)

func bfReview(id, camera string, start time.Time) models.Review {
	var r models.Review
	r.ID = id
	r.Camera = camera
	r.StartTime = float64(start.Unix())
	return r
}

// Classification: expired past 45m, known skipped, replay capped at
// 5, the rest overflow — oldest first, watermark at the newest.
func TestPlanBackfill(t *testing.T) {
	now := time.Date(2026, 12, 16, 14, 0, 0, 0, time.Local)
	reviews := []models.Review{
		bfReview("old", "front_door", now.Add(-50*time.Minute)),
		bfReview("known", "front_door", now.Add(-30*time.Minute)),
	}
	for i := 0; i < 7; i++ {
		reviews = append(reviews, bfReview(string(rune('a'+i)), "garage",
			now.Add(-time.Duration(20-i)*time.Minute)))
	}
	plan := planBackfill(reviews, now, func(id string) bool { return id == "known" })
	if plan.expired != 1 || plan.skipped != 1 {
		t.Errorf("expired/skipped = %d/%d, want 1/1", plan.expired, plan.skipped)
	}
	if len(plan.replay) != backfillReplayCap || plan.overflow != 2 {
		t.Errorf("replay/overflow = %d/%d, want %d/2", len(plan.replay), plan.overflow, backfillReplayCap)
	}
	if plan.replay[0].ID != "a" || plan.replay[4].ID != "e" {
		t.Errorf("replay order = %s..%s, want a..e (oldest first)", plan.replay[0].ID, plan.replay[4].ID)
	}
	if len(plan.overflowReviews) != plan.overflow || plan.overflowReviews[0].ID != "f" {
		t.Errorf("overflow reviews = %v, want %d starting at f", plan.overflowReviews, plan.overflow)
	}
	if len(plan.overflowCameras) != 1 || plan.overflowCameras[0] != "garage" {
		t.Errorf("overflow cameras = %v", plan.overflowCameras)
	}
	wantWM := float64(now.Add(-14 * time.Minute).Unix())
	if plan.watermark != wantWM {
		t.Errorf("watermark = %v, want %v", plan.watermark, wantWM)
	}
}

// Exactly at the 45-minute stale limit counts as expired, matching
// the polling path's isStale boundary.
func TestPlanBackfillStaleBoundary(t *testing.T) {
	now := time.Date(2026, 12, 16, 14, 0, 0, 0, time.Local)
	plan := planBackfill([]models.Review{
		bfReview("edge", "front_door", now.Add(-45*time.Minute)),
		bfReview("fresh", "front_door", now.Add(-44*time.Minute)),
	}, now, func(string) bool { return false })
	if plan.expired != 1 || len(plan.replay) != 1 || plan.replay[0].ID != "fresh" {
		t.Errorf("plan = %+v, want edge expired, fresh replayed", plan)
	}
}

// backfillHonestySetup wires a fake Frigate review API and isolated
// backfill state for one maybeBackfill pass.
func backfillHonestySetup(t *testing.T, handler http.HandlerFunc) string {
	t.Helper()
	srv := httptest.NewServer(handler)
	t.Cleanup(srv.Close)
	orig := config.ConfigData
	t.Cleanup(func() { config.ConfigData = orig })
	config.ConfigData = config.Config{
		App: models.App{Mode: "reviews"},
		Frigate: models.Frigate{Server: srv.URL,
			MQTT: models.MQTT{Enabled: true}},
		Alerts: models.Alerts{General: models.General{
			MQTTBackfill: models.MQTTBackfill{Enabled: models.BoolPtr(true)}}},
	}
	stateFile := filepath.Join(t.TempDir(), "mqtt_backfill.json")
	backfillMu.Lock()
	origFile, origWM, origDown, origLoaded :=
		backfillFile, backfillWatermark, backfillDownSince, backfillLoaded
	backfillFile, backfillWatermark, backfillDownSince, backfillLoaded =
		stateFile, 0, time.Time{}, false
	backfillMu.Unlock()
	notifier.SetBackfillStatus(notifier.BackfillStatus{})
	t.Cleanup(func() {
		backfillMu.Lock()
		backfillFile, backfillWatermark, backfillDownSince, backfillLoaded =
			origFile, origWM, origDown, origLoaded
		backfillMu.Unlock()
		notifier.SetBackfillStatus(notifier.BackfillStatus{})
	})
	return stateFile
}

// A fetch that returns the full pull cap marks the status truncated
// (counts are a floor), and the state file lands at 0600.
func TestBackfillFetchTruncatedMarked(t *testing.T) {
	now := time.Now()
	reviews := make([]models.Review, 0, backfillFetchCap)
	for i := 0; i < backfillFetchCap; i++ {
		reviews = append(reviews, bfReview(fmt.Sprintf("r%d", i), "garage",
			now.Add(-2*time.Hour).Add(time.Duration(i)*time.Second)))
	}
	payload, _ := json.Marshal(reviews)
	stateFile := backfillHonestySetup(t, func(w http.ResponseWriter, r *http.Request) {
		_, _ = w.Write(payload)
	})
	maybeBackfill()
	st := notifier.GetBackfillStatus()
	if !st.FetchTruncated || st.FetchLimit != backfillFetchCap {
		t.Fatalf("status = %+v, want fetch_truncated at limit %d", st, backfillFetchCap)
	}
	if st.Expired != backfillFetchCap || !st.Effective || st.LastError != "" {
		t.Fatalf("status = %+v, want %d expired, effective, no error", st, backfillFetchCap)
	}
	info, err := os.Stat(stateFile)
	if err != nil {
		t.Fatalf("state file: %v", err)
	}
	if info.Mode().Perm() != 0o600 {
		t.Errorf("state file mode = %v, want 0600", info.Mode().Perm())
	}
}

// A failed fetch writes the failure into the status (previous
// counts preserved, never presented as fresh) and persists it.
func TestBackfillFetchFailureWritesStatus(t *testing.T) {
	stateFile := backfillHonestySetup(t, func(w http.ResponseWriter, r *http.Request) {
		w.WriteHeader(http.StatusInternalServerError)
	})
	prevCheck := time.Now().Add(-time.Hour)
	notifier.SetBackfillStatus(notifier.BackfillStatus{
		Enabled: true, LastCheckAt: prevCheck, DownMinutes: 9, Recovered: 3})
	maybeBackfill()
	st := notifier.GetBackfillStatus()
	if st.LastError != "fetch_failed" || st.LastErrorAt.IsZero() {
		t.Fatalf("status = %+v, want fetch_failed with time", st)
	}
	if st.Recovered != 3 || !st.LastCheckAt.Equal(prevCheck) {
		t.Fatalf("status = %+v, want previous counts/check preserved", st)
	}
	data, err := os.ReadFile(stateFile)
	if err != nil {
		t.Fatalf("state file: %v", err)
	}
	if !strings.Contains(string(data), `"last_error":"fetch_failed"`) {
		t.Errorf("persisted state lacks last_error: %s", data)
	}
}

// An undecodable fetch is recorded under its own category.
func TestBackfillUndecodableWritesStatus(t *testing.T) {
	backfillHonestySetup(t, func(w http.ResponseWriter, r *http.Request) {
		_, _ = w.Write([]byte("not json"))
	})
	maybeBackfill()
	if st := notifier.GetBackfillStatus(); st.LastError != "undecodable" {
		t.Fatalf("status = %+v, want undecodable", st)
	}
}
