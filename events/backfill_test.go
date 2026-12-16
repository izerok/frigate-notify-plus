package events

import (
	"testing"
	"time"

	"github.com/izerok/frigate-notify-plus/models"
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
