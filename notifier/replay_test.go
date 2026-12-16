package notifier

import (
	"fmt"
	"testing"
	"time"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
)

func seedReplayHistory(t *testing.T, entries []HistoryEntry) {
	t.Helper()
	ClearHistory()
	historyMu.Lock()
	historyEntries = append(historyEntries, entries...)
	historyMu.Unlock()
	t.Cleanup(ClearHistory)
}

func replayCfg(gen models.General) config.Config {
	if gen.VisitMerge == "" {
		gen.VisitMerge = "off"
	}
	return config.Config{Alerts: models.Alerts{
		General: gen,
		Webhook: []models.Webhook{{AlertCommon: models.AlertCommon{Enabled: true},
			Server: "http://127.0.0.1/hook", Method: "POST"}},
	}}
}

func sentEntry(id, camera, label string, at time.Time) HistoryEntry {
	return HistoryEntry{ID: id, Time: at, Camera: camera, Labels: []string{label},
		Kind: KindAlert, Decision: DecisionSent}
}

// Grouping simulation: a 3-camera walk that rang 3 times would ring
// once + one summary with grouping on — the "少响几条" number the
// preview exists to show before the user enables it.
func TestReplayIncidentGroupingSimulation(t *testing.T) {
	now := time.Date(2026, 12, 16, 12, 0, 0, 0, time.UTC)
	seedReplayHistory(t, []HistoryEntry{
		sentEntry("a", "front_door", "person", now.Add(-time.Hour)),
		sentEntry("b", "side_yard", "person", now.Add(-time.Hour+time.Minute)),
		sentEntry("c", "back_yard", "person", now.Add(-time.Hour+2*time.Minute)),
	})
	cfg := replayCfg(models.General{IncidentGrouping: models.IncidentGrouping{
		Enabled: models.BoolPtr(true), WindowSeconds: models.IntPtr(180)}})
	out := ReplayPreviewFor(cfg, 7, now)
	if out.WouldSend != 1 || out.IncidentFolded != 2 || out.IncidentSummaries != 1 {
		t.Fatalf("preview=%+v, want send=1 folded=2 summaries=1", out)
	}
	if out.NewlySuppressed != 2 || out.SuppressedBy[ReasonIncidentMerged] != 2 {
		t.Fatalf("newly suppressed=%d by=%v, want 2 incident_merged", out.NewlySuppressed, out.SuppressedBy)
	}
	if out.Reliable {
		t.Fatal("3-entry sample must be flagged unreliable")
	}
}

// Tightening the cooldown: the useful-marked alert it would newly
// swallow is called out separately from the false-alarm win.
func TestReplayCooldownUsefulSuppressed(t *testing.T) {
	now := time.Date(2026, 12, 16, 12, 0, 0, 0, time.UTC)
	useful := sentEntry("u", "front_door", "person", now.Add(-time.Hour+time.Minute))
	useful.Feedback = FeedbackUseful
	falseAlarm := sentEntry("f", "front_door", "person", now.Add(-time.Hour+2*time.Minute))
	falseAlarm.Feedback = FeedbackFalseAlarm
	seedReplayHistory(t, []HistoryEntry{
		sentEntry("a", "front_door", "person", now.Add(-time.Hour)), useful, falseAlarm,
	})
	out := ReplayPreviewFor(replayCfg(models.General{Cooldown: 300}), 7, now)
	if out.WouldSend != 1 || out.NewlySuppressed != 2 {
		t.Fatalf("preview=%+v, want send=1 newly_suppressed=2", out)
	}
	if out.UsefulSuppressed != 1 || out.FalseAlarmSuppressed != 1 {
		t.Fatalf("useful=%d false=%d, want 1/1", out.UsefulSuppressed, out.FalseAlarmSuppressed)
	}
	if len(out.Samples["useful_suppressed"]) != 1 || out.Samples["useful_suppressed"][0] != "u" {
		t.Fatalf("useful samples=%v, want [u]", out.Samples["useful_suppressed"])
	}
}

// Relaxing rules releases what the old rules held: an entry suppressed
// by cooldown rings under a zero-cooldown proposal.
func TestReplayNewlyReleased(t *testing.T) {
	now := time.Date(2026, 12, 16, 12, 0, 0, 0, time.UTC)
	held := sentEntry("h", "front_door", "person", now.Add(-time.Hour))
	held.Decision = DecisionSuppressed
	held.ReasonCode = ReasonCooldown
	seedReplayHistory(t, []HistoryEntry{held})
	out := ReplayPreviewFor(replayCfg(models.General{}), 7, now)
	if out.NewlyReleased != 1 || out.WouldSend != 1 {
		t.Fatalf("preview=%+v, want released=1 send=1", out)
	}
}

// The unknown bucket: score/sub-label filters, upstream suppressions
// and threat-bound rules on unknown-threat entries are counted as
// unknown with reasons, never guessed into send/suppress.
func TestReplayUnknownBucket(t *testing.T) {
	now := time.Date(2026, 12, 16, 12, 0, 0, 0, time.UTC)
	upstream := sentEntry("up", "front_door", "person", now.Add(-3*time.Hour))
	upstream.Decision = DecisionSuppressed
	upstream.ReasonCode = ReasonLabelBlocked
	seedReplayHistory(t, []HistoryEntry{
		sentEntry("a", "front_door", "person", now.Add(-2*time.Hour)),
		upstream,
	})
	// Only profile filters by sub-label: eligibility unknowable.
	cfg := replayCfg(models.General{})
	cfg.Alerts.Webhook[0].Filters.Sublabels = []string{"alice"}
	out := ReplayPreviewFor(cfg, 7, now)
	if out.Unknown != 2 || out.UnknownBy["score_or_sublabel_filter"] != 1 ||
		out.UnknownBy["upstream_filter"] != 1 {
		t.Fatalf("unknown=%d by=%v, want 2 (1 score/sublabel + 1 upstream)", out.Unknown, out.UnknownBy)
	}
	if out.WouldSend != 0 || out.NewlySuppressed != 0 {
		t.Fatalf("unknown entries leaked into verdicts: %+v", out)
	}

	// Threat-bound rule + unknown threat: routed set differs between
	// extremes (min_threat 1 to webhook; no match = none), so unknown.
	cfg2 := replayCfg(models.General{})
	cfg2.Alerts.Routing = models.Routing{NoMatch: "none", Rules: []models.RoutingRule{{
		Name: "suspicious-only", MinThreat: models.IntPtr(1),
		Targets: []models.RoutingTarget{{Provider: "webhook", Index: models.IntPtr(0)}},
	}}}
	out2 := ReplayPreviewFor(cfg2, 7, now)
	if out2.UnknownBy["threat_unknown"] != 1 {
		t.Fatalf("threat unknown=%v, want threat_unknown=1", out2.UnknownBy)
	}
}

// Hourly cap is the backend's rolling window, not fixed clock buckets
// (the old frontend what-if used buckets and got this case wrong):
// cap 1, alerts at :50, +20m, +50m — rolling sends only the first.
func TestReplayHourlyCapRollingWindow(t *testing.T) {
	now := time.Date(2026, 12, 16, 12, 0, 0, 0, time.UTC)
	base := now.Add(-3 * time.Hour)
	seedReplayHistory(t, []HistoryEntry{
		sentEntry("a", "front_door", "person", base.Add(50*time.Minute)),
		sentEntry("b", "garage", "car", base.Add(70*time.Minute)),
		sentEntry("c", "garage", "car", base.Add(100*time.Minute)),
	})
	out := ReplayPreviewFor(replayCfg(models.General{MaxNotificationsPerHour: 1}), 7, now)
	if out.WouldSend != 1 || out.SuppressedBy[ReasonHourlyCap] != 2 {
		t.Fatalf("preview=%+v, want send=1 cap-suppressed=2 (rolling window)", out)
	}
}

// A reliable sample: >=20 entries spanning >=24h.
func TestReplayReliableSample(t *testing.T) {
	now := time.Date(2026, 12, 16, 12, 0, 0, 0, time.UTC)
	var entries []HistoryEntry
	for i := 0; i < 25; i++ {
		entries = append(entries, sentEntry(fmt.Sprintf("e%d", i),
			"front_door", "person", now.Add(-time.Duration(48-i)*time.Hour)))
	}
	seedReplayHistory(t, entries)
	out := ReplayPreviewFor(replayCfg(models.General{}), 7, now)
	if !out.Reliable || out.Sample != 25 || out.WouldSend != 25 {
		t.Fatalf("preview sample=%d reliable=%v send=%d, want 25/true/25",
			out.Sample, out.Reliable, out.WouldSend)
	}
}

// profileMetas (proposed-config enumeration) must match the live
// sender enumeration key-for-key, or the preview judges a different
// channel set than the live path sends to.
func TestProfileMetasMatchLiveSenders(t *testing.T) {
	orig := config.ConfigData
	t.Cleanup(func() { config.ConfigData = orig })
	cfg := replayCfg(models.General{})
	cfg.Alerts.Bark = []models.Bark{{AlertCommon: models.AlertCommon{Enabled: true}},
		{AlertCommon: models.AlertCommon{Enabled: false}}}
	cfg.Alerts.Telegram = []models.Telegram{{AlertCommon: models.AlertCommon{Enabled: true,
		Filters: models.AlertFilter{Cameras: []string{"front_door"}}}}}
	config.ConfigData = cfg
	metas := profileMetas(cfg)
	live := allProfileSenders()
	if len(metas) != len(live) {
		t.Fatalf("metas=%d live=%d", len(metas), len(live))
	}
	for i := range metas {
		if metas[i].name != live[i].name || metas[i].index != live[i].index ||
			metas[i].enabled != live[i].enabled {
			t.Fatalf("meta[%d]=%+v live=%s#%d enabled=%v", i, metas[i],
				live[i].name, live[i].index, live[i].enabled)
		}
	}
}
