package notifier

import (
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/izerok/frigate-notify-plus/models"
)

func resetStats(t *testing.T) string {
	t.Helper()
	path := filepath.Join(t.TempDir(), "stats.json")
	SetStatsFile(path)
	ClearHistory()
	t.Cleanup(func() {
		SetStatsFile("")
		ClearHistory()
	})
	return path
}

func TestStatsAggregationAndDigest(t *testing.T) {
	resetStats(t)
	RecordHistory(models.Event{Camera: "front", Label: "person"}, []string{"telegram", "webhook"}, false, false)
	RecordHistory(models.Event{Camera: "front", Label: "person"}, []string{"telegram"}, false, false)
	RecordHistory(models.Event{Camera: "garage", Label: "car"}, nil, false, false) // failed
	RecordMutedDrop(models.Event{Camera: "garage", Label: "car"}, time.Now().Add(time.Hour))
	RecordHistory(models.Event{Camera: "front"}, []string{"telegram"}, false, true) // test: excluded

	now := time.Now()
	agg := AggregateStats(now.Add(-24*time.Hour), now)
	if agg.Total != 4 {
		t.Fatalf("total=%d, want 4 (test entry excluded)", agg.Total)
	}
	if agg.ByResult[ResultSent] != 2 || agg.ByResult[ResultFailed] != 1 || agg.ByResult[ResultMuted] != 1 {
		t.Errorf("byResult=%v", agg.ByResult)
	}
	if agg.ByCamera["front"] != 2 || agg.ByCamera["garage"] != 2 {
		t.Errorf("byCamera=%v", agg.ByCamera)
	}
	if agg.ByChannel["telegram"] != 2 || agg.ByChannel["webhook"] != 1 {
		t.Errorf("byChannel=%v", agg.ByChannel)
	}
	if !agg.HasFailure || len(agg.Failures) != 1 {
		t.Errorf("failures=%v has=%v", agg.Failures, agg.HasFailure)
	}

	text := BuildStatsDigest("daily", now)
	for _, want := range []string{"通知统计", "过去 24 小时", "共 4 条", "已发送 2", "失败 1", "相机排行", "front 2", "渠道投递", "telegram 2", "最忙时段", "最近失败"} {
		if !strings.Contains(text, want) {
			t.Errorf("digest missing %q:\n%s", want, text)
		}
	}
	weekly := BuildStatsDigest("weekly", now)
	if !strings.Contains(weekly, "过去 7 天") {
		t.Errorf("weekly digest:\n%s", weekly)
	}
}

func TestStatsPersistence(t *testing.T) {
	path := resetStats(t)
	RecordHistory(models.Event{Camera: "front"}, []string{"telegram"}, false, false)
	// Reload from disk: counters survive, history does not need to.
	SetStatsFile(path)
	now := time.Now()
	if agg := AggregateStats(now.Add(-time.Hour), now); agg.Total != 1 {
		t.Fatalf("after reload total=%d, want 1", agg.Total)
	}
}

func TestStatsDigestDue(t *testing.T) {
	mon := time.Date(2026, 12, 14, 8, 0, 0, 0, time.Local) // Monday
	daily := models.StatsDigest{Enabled: models.BoolPtr(true), Frequency: "daily", Time: "08:00"}
	if !statsDigestDue(daily, mon, "") {
		t.Error("daily due at 08:00")
	}
	if statsDigestDue(daily, mon, "2026-12-14") {
		t.Error("daily already fired today")
	}
	if statsDigestDue(daily, mon.Add(time.Minute), "") {
		t.Error("daily not due at 08:01")
	}
	weekly := models.StatsDigest{Enabled: models.BoolPtr(true), Frequency: "weekly", Time: "08:00", Weekday: models.IntPtr(1)}
	if !statsDigestDue(weekly, mon, "") {
		t.Error("weekly due Monday")
	}
	if statsDigestDue(weekly, mon.AddDate(0, 0, 1), "") {
		t.Error("weekly not due Tuesday")
	}
	off := models.StatsDigest{Enabled: models.BoolPtr(false), Frequency: "daily", Time: "08:00"}
	if statsDigestDue(off, mon, "") {
		t.Error("disabled digest never due")
	}
}
