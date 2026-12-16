package notifier

import (
	"path/filepath"
	"testing"
	"time"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
)

func stormSeed(t *testing.T, now time.Time, days int) {
	t.Helper()
	var entries []HistoryEntry
	cams := []string{"front_door", "side_yard", "back_yard"}
	for d := 0; d < days; d++ {
		base := now.Add(-time.Duration(d)*24*time.Hour - 2*time.Hour)
		for i, cam := range cams {
			entries = append(entries, sentEntry(
				"storm-"+itoa(d)+"-"+itoa(i), cam, "person",
				base.Add(time.Duration(i)*time.Minute)))
		}
	}
	seedReplayHistory(t, entries)
}

// Bursts on two days with grouping off suggest grouping, with the
// fewer-rings number from the real replay; dismissing silences it
// for the cooldown and undo brings it back. Nothing auto-enables.
func TestDetectStormSuggestsAndDismisses(t *testing.T) {
	orig := config.ConfigData
	t.Cleanup(func() { config.ConfigData = orig })
	config.ConfigData = replayCfg(models.General{})
	SetInsightsStateFile(filepath.Join(t.TempDir(), "insights.json"))
	t.Cleanup(func() { SetInsightsStateFile("") })

	now := time.Date(2026, 12, 16, 12, 0, 0, 0, time.Local)
	stormSeed(t, now, 2)
	st := DetectStorm(now)
	if !st.Detected {
		t.Fatalf("storm not detected: %+v", st)
	}
	if st.BurstEntries != 6 || st.Days != 2 || len(st.Cameras) != 3 {
		t.Fatalf("storm shape = %+v, want 6 entries / 2 days / 3 cameras", st)
	}
	if st.LessRings < 2 || st.Summaries < 1 {
		t.Fatalf("replay estimate less=%d summaries=%d, want >=2/>=1", st.LessRings, st.Summaries)
	}
	if config.ConfigData.Alerts.General.IncidentGroupingOn() {
		t.Fatal("detection must never enable grouping by itself")
	}
	until := DismissStormSuggestion(now)
	if !until.After(now) {
		t.Fatalf("dismiss until = %v, want after now", until)
	}
	if st2 := DetectStorm(now); st2.DismissedUntil == nil {
		t.Fatalf("dismissed storm lacks cooldown: %+v", st2)
	}
	UndismissStormSuggestion()
	if st3 := DetectStorm(now); st3.DismissedUntil != nil {
		t.Fatalf("undismissed storm still cooled down: %+v", st3)
	}
}

// One burst day is not a pattern; grouping already on never nags.
func TestDetectStormGuards(t *testing.T) {
	orig := config.ConfigData
	t.Cleanup(func() { config.ConfigData = orig })
	SetInsightsStateFile(filepath.Join(t.TempDir(), "insights.json"))
	t.Cleanup(func() { SetInsightsStateFile("") })
	now := time.Date(2026, 12, 16, 12, 0, 0, 0, time.Local)

	config.ConfigData = replayCfg(models.General{})
	stormSeed(t, now, 1)
	if st := DetectStorm(now); st.Detected {
		t.Fatalf("single-day burst suggested: %+v", st)
	}

	stormSeed(t, now, 2)
	config.ConfigData = replayCfg(models.General{IncidentGrouping: models.IncidentGrouping{
		Enabled: models.BoolPtr(true)}})
	if st := DetectStorm(now); st.Detected {
		t.Fatalf("grouping on still suggested: %+v", st)
	}
}

// 7-day rates: sufficient sample gives a rate, thin sample withholds
// it, skipped and out-of-window deliveries never count.
func TestChannelRates7dSampleGuard(t *testing.T) {
	now := time.Date(2026, 12, 16, 12, 0, 0, 0, time.Local)
	var entries []HistoryEntry
	for i := 0; i < 9; i++ {
		e := sentEntry("bark-ok-"+itoa(i), "front_door", "person", now.Add(-time.Duration(i+1)*time.Hour))
		e.Deliveries = []Delivery{{Provider: "bark", Index: 0, Status: DeliverySent, LatencyMs: 100}}
		entries = append(entries, e)
	}
	bad := sentEntry("bark-bad", "front_door", "person", now.Add(-time.Hour))
	bad.Deliveries = []Delivery{{Provider: "bark", Index: 0, Status: DeliveryFailed}}
	entries = append(entries, bad)
	for i := 0; i < 3; i++ {
		e := sentEntry("hook-"+itoa(i), "garage", "car", now.Add(-time.Duration(i+1)*time.Hour))
		e.Deliveries = []Delivery{{Provider: "webhook", Index: 0, Status: DeliverySent},
			{Provider: "webhook", Index: 1, Status: DeliverySkipped}}
		entries = append(entries, e)
	}
	old := sentEntry("old", "garage", "car", now.Add(-8*24*time.Hour))
	old.Deliveries = []Delivery{{Provider: "bark", Index: 0, Status: DeliveryFailed}}
	entries = append(entries, old)
	seedReplayHistory(t, entries)

	rates := ChannelRates7d(now)
	byKey := map[string]ChannelRate7d{}
	for _, r := range rates {
		byKey[r.Provider+"#"+itoa(r.Index)] = r
	}
	bark, ok := byKey["bark#0"]
	if !ok || !bark.Sufficient || bark.Rate == nil || *bark.Rate != 90 || bark.Sample != 10 {
		t.Fatalf("bark rate = %+v, want 90%% of 10 sufficient", bark)
	}
	if bark.MedianLatencyMs != 100 {
		t.Fatalf("bark median latency = %d, want 100", bark.MedianLatencyMs)
	}
	hook, ok := byKey["webhook#0"]
	if !ok || hook.Sufficient || hook.Rate != nil || hook.Sample != 3 {
		t.Fatalf("webhook rate = %+v, want sample 3 insufficient, no rate", hook)
	}
	if _, ok := byKey["webhook#1"]; ok {
		t.Fatal("skipped-only profile must not appear")
	}
}
