package notifier

import (
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
)

// waitLedgerEntry polls the ledger until an entry matches, since delivery
// and recording finish in the background.
func waitLedgerEntry(t *testing.T, what string, match func(HistoryEntry) bool) HistoryEntry {
	t.Helper()
	deadline := time.Now().Add(5 * time.Second)
	for time.Now().Before(deadline) {
		for _, e := range History() {
			if match(e) {
				return e
			}
		}
		time.Sleep(10 * time.Millisecond)
	}
	t.Fatalf("no ledger entry for %s; history=%+v", what, History())
	return HistoryEntry{}
}

func ledgerEvent(reviewID string) models.Event {
	ev := models.Event{ID: "evt-" + reviewID, Camera: "front_door", Label: "person", HasSnapshot: false, HasClip: true}
	ev.Extra.ReviewID = reviewID
	return ev
}

// TestLedgerPartialFailure: one channel delivers, one fails — the entry
// is partial with both per-channel results, not a plain "sent".
func TestLedgerPartialFailure(t *testing.T) {
	gateSetup(t)
	config.ConfigData.Alerts.Webhook = append(config.ConfigData.Alerts.Webhook, models.Webhook{
		AlertCommon: models.AlertCommon{Enabled: true},
		Server:      "http://127.0.0.1:1/hook", Method: "POST",
	})
	config.Internal.Status.Notifications.Webhook = make([]models.NotifierStatus, 2)

	SendAlert([]models.Event{ledgerEvent("rev-partial")})
	entry := waitLedgerEntry(t, "partial entry", func(e HistoryEntry) bool {
		return e.ReviewID == "rev-partial"
	})
	if entry.Decision != DecisionPartial || entry.Result != ResultPartial {
		t.Fatalf("decision/result = %s/%s, want partial/partial", entry.Decision, entry.Result)
	}
	if entry.ReasonCode != ReasonProviderFailed {
		t.Errorf("reason = %q, want provider_failed", entry.ReasonCode)
	}
	if len(entry.Deliveries) != 2 {
		t.Fatalf("deliveries = %+v, want 2", entry.Deliveries)
	}
	byIndex := map[int]Delivery{}
	for _, d := range entry.Deliveries {
		byIndex[d.Index] = d
	}
	if byIndex[0].Status != DeliverySent {
		t.Errorf("webhook#0 = %+v, want sent", byIndex[0])
	}
	if byIndex[1].Status != DeliveryFailed || byIndex[1].Error == "" {
		t.Errorf("webhook#1 = %+v, want failed with error", byIndex[1])
	}
	if entry.ID == "" || entry.Kind != KindAlert {
		t.Errorf("entry id/kind = %q/%q", entry.ID, entry.Kind)
	}
	if len(entry.Gates) == 0 || entry.Gates[len(entry.Gates)-1].Gate != "delivery" {
		t.Errorf("gates = %+v, want delivery gate last", entry.Gates)
	}
	if entry.Routing == nil || len(entry.Routing.Targets) != 2 {
		t.Errorf("routing = %+v, want both targets", entry.Routing)
	}
	// Status counters agree with the ledger (single recording point).
	if config.Internal.Status.Notifications.Webhook[0].Sent != 1 ||
		config.Internal.Status.Notifications.Webhook[1].Failed != 1 {
		t.Errorf("status counters = %+v", config.Internal.Status.Notifications.Webhook)
	}
}

// TestLedgerCooldownSuppressionAndCoalesce: the second and third alerts
// inside the cooldown are recorded as one coalesced suppression.
func TestLedgerCooldownSuppressionAndCoalesce(t *testing.T) {
	gateSetup(t)
	SendAlert([]models.Event{ledgerEvent("rev-first")})
	waitLedgerEntry(t, "sent entry", func(e HistoryEntry) bool {
		return e.ReviewID == "rev-first" && e.Decision == DecisionSent
	})

	SendAlert([]models.Event{ledgerEvent("rev-cooled")})
	entry := waitLedgerEntry(t, "cooldown entry", func(e HistoryEntry) bool {
		return e.ReviewID == "rev-cooled"
	})
	if entry.Decision != DecisionSuppressed || entry.ReasonCode != ReasonCooldown {
		t.Fatalf("entry = %+v, want suppressed/cooldown", entry)
	}
	if entry.ReasonArgs["cooldown_seconds"] != "60" {
		t.Errorf("reason args = %v", entry.ReasonArgs)
	}

	SendAlert([]models.Event{ledgerEvent("rev-cooled")})
	waitLedgerEntry(t, "coalesced cooldown entry", func(e HistoryEntry) bool {
		return e.ReviewID == "rev-cooled" && e.Coalesced == 1
	})
	count := 0
	for _, e := range History() {
		if e.ReviewID == "rev-cooled" {
			count++
		}
	}
	if count != 1 {
		t.Errorf("cooled entries = %d, want 1 coalesced", count)
	}
}

// TestLedgerProviderFilterSuppression: every profile filtered out is
// recorded with the per-profile sub-reasons.
func TestLedgerProviderFilterSuppression(t *testing.T) {
	gateSetup(t)
	config.ConfigData.Alerts.General.Cooldown = 0
	config.ConfigData.Alerts.Webhook[0].Filters.Cameras = []string{"other_cam"}

	SendAlert([]models.Event{ledgerEvent("rev-filtered")})
	entry := waitLedgerEntry(t, "provider_filter entry", func(e HistoryEntry) bool {
		return e.ReviewID == "rev-filtered"
	})
	if entry.Decision != DecisionSuppressed || entry.ReasonCode != ReasonProviderFilter {
		t.Fatalf("entry = %+v, want suppressed/provider_filter", entry)
	}
	if !strings.Contains(entry.ReasonArgs["profiles"], "webhook#0:provider_filter:camera") {
		t.Errorf("profiles arg = %q", entry.ReasonArgs["profiles"])
	}
	if len(entry.Deliveries) != 1 || entry.Deliveries[0].Status != DeliverySkipped {
		t.Errorf("deliveries = %+v, want one skipped", entry.Deliveries)
	}
}

// TestLedgerNoEligibleProvider: no enabled profile at all.
func TestLedgerNoEligibleProvider(t *testing.T) {
	gateSetup(t)
	config.ConfigData.Alerts.Webhook[0].Enabled = false

	SendAlert([]models.Event{ledgerEvent("rev-none")})
	entry := waitLedgerEntry(t, "no_eligible entry", func(e HistoryEntry) bool {
		return e.ReviewID == "rev-none"
	})
	if entry.ReasonCode != ReasonNoEligibleProvider || entry.Decision != DecisionSuppressed {
		t.Fatalf("entry = %+v, want suppressed/no_eligible_provider", entry)
	}
}

// TestLedgerRoutingNoTarget: a matching rule whose targets resolve to no
// eligible profile is recorded, with the rule named.
func TestLedgerRoutingNoTarget(t *testing.T) {
	gateSetup(t)
	config.ConfigData.Alerts.General.Cooldown = 0
	config.ConfigData.Alerts.Routing.Rules = []models.RoutingRule{{
		Name:    "front-telegram-only",
		Cameras: []string{"front_door"},
		Targets: []models.RoutingTarget{{Provider: "telegram", Index: models.IntPtr(0)}},
	}}

	SendAlert([]models.Event{ledgerEvent("rev-routing")})
	entry := waitLedgerEntry(t, "routing_no_target entry", func(e HistoryEntry) bool {
		return e.ReviewID == "rev-routing"
	})
	if entry.ReasonCode != ReasonRoutingNoTarget {
		t.Fatalf("entry = %+v, want routing_no_target", entry)
	}
	if entry.Routing == nil || len(entry.Routing.MatchedRules) != 1 ||
		entry.Routing.MatchedRules[0] != "front-telegram-only" {
		t.Errorf("routing = %+v", entry.Routing)
	}
}

// TestLedgerCoalesceRules pins the merge key: same review + same reason
// merges, a different reason or an intervening send does not.
func TestLedgerCoalesceRules(t *testing.T) {
	ClearHistory()
	t.Cleanup(ClearHistory)
	ev := ledgerEvent("rev-merge")
	for i := 0; i < 3; i++ {
		RecordSuppressed(ev, ReasonQuietGlobal, nil, nil)
	}
	RecordSuppressed(ev, ReasonZoneBlocked, nil, nil)
	if got := History(); len(got) != 2 || got[1].Coalesced != 2 {
		t.Fatalf("history = %+v, want quiet coalesced x2 + zone", got)
	}
	RecordHistory(ev, []string{"webhook"}, false, false)
	RecordSuppressed(ev, ReasonQuietGlobal, nil, nil)
	quiet := 0
	for _, e := range History() {
		if e.ReasonCode == ReasonQuietGlobal {
			quiet++
		}
	}
	if quiet != 2 {
		t.Errorf("quiet entries = %d, want 2 (send breaks the run)", quiet)
	}
}

// TestLedgerRetention: the independent retention caps the ledger,
// suppressions included.
func TestLedgerRetention(t *testing.T) {
	ClearHistory()
	SetHistoryRetention(100)
	t.Cleanup(func() {
		SetHistoryRetention(DefaultHistoryRetention)
		ClearHistory()
	})
	for i := 0; i < 150; i++ {
		RecordSuppressed(ledgerEvent(fmt.Sprintf("rev-%d", i)), ReasonCooldown, nil, nil)
	}
	if n := len(History()); n != 100 {
		t.Fatalf("history len = %d, want 100", n)
	}
	if DefaultHistoryRetention != 2000 || MaxHistoryRetention != 20000 {
		t.Errorf("defaults = %d/%d, want 2000/20000", DefaultHistoryRetention, MaxHistoryRetention)
	}
}

// TestLedgerOldLinesLoad: pre-ledger history.jsonl lines load unchanged
// and derive kind/decision on read.
func TestLedgerOldLinesLoad(t *testing.T) {
	path := filepath.Join(t.TempDir(), "history.jsonl")
	old := `{"time":"2026-12-01T08:00:00Z","event_id":"evt-old-1","camera":"front","labels":["person"],"providers":["webhook"],"ok":true,"result":"sent","detail":"webhook"}
{"time":"2026-12-01T08:05:00Z","event_id":"evt-old-2","camera":"front","ok":false,"result":"muted","detail":"已静默至 09:00"}
{"time":"2026-12-01T08:10:00Z","camera":"garage","ok":false,"detail":"相机通知已关闭"}
`
	if err := os.WriteFile(path, []byte(old), 0o644); err != nil {
		t.Fatal(err)
	}
	SetHistoryFile(path)
	t.Cleanup(func() {
		SetHistoryFile("")
		ClearHistory()
	})
	got := History()
	if len(got) != 3 {
		t.Fatalf("loaded %d entries, want 3", len(got))
	}
	if DecisionOf(got[2]) != DecisionSent || KindOf(got[2]) != KindAlert {
		t.Errorf("old sent entry derives %s/%s", DecisionOf(got[2]), KindOf(got[2]))
	}
	if DecisionOf(got[1]) != DecisionSuppressed {
		t.Errorf("old muted entry derives %s", DecisionOf(got[1]))
	}
	if DecisionOf(got[0]) != DecisionSuppressed || ResultOf(got[0]) != ResultFiltered {
		t.Errorf("old switch-off entry derives %s/%s", DecisionOf(got[0]), ResultOf(got[0]))
	}
	if p := QueryHistory(HistoryQuery{Decision: DecisionSuppressed}); p.Total != 2 {
		t.Errorf("decision filter total = %d, want 2", p.Total)
	}
}

// TestLedgerSummaryCounts: decisions and reasons count coalesced repeats.
func TestLedgerSummaryCounts(t *testing.T) {
	ClearHistory()
	t.Cleanup(ClearHistory)
	ev := ledgerEvent("rev-sum")
	RecordHistory(ev, []string{"webhook"}, false, false)
	for i := 0; i < 3; i++ {
		RecordSuppressed(ev, ReasonCooldown, nil, nil)
	}
	RecordSuppressed(ledgerEvent("rev-sum-2"), ReasonQuietGlobal, nil, nil)
	sum := SummarizeLedger(24 * time.Hour)
	if sum.Total != 5 || sum.ByDecision[DecisionSent] != 1 || sum.ByDecision[DecisionSuppressed] != 4 {
		t.Fatalf("summary = %+v", sum)
	}
	if sum.ByReason[ReasonCooldown] != 3 || len(sum.TopReasons) == 0 || sum.TopReasons[0].Reason != ReasonCooldown {
		t.Errorf("by_reason = %v top = %v", sum.ByReason, sum.TopReasons)
	}
	// Disturbance view: only the sent entry counts per camera, the four
	// suppressed ones do not (by_camera counts every decision).
	cam := ev.Camera
	if sum.ByCameraSent[cam] != 1 || sum.ByCamera[cam] != 5 {
		t.Errorf("by_camera_sent = %v by_camera = %v, want sent 1 of 5 for %q", sum.ByCameraSent, sum.ByCamera, cam)
	}
	// Trend buckets: 24 hourly buckets summing to sent+partial, so the
	// overview trend can never undercount past the newest-100 mirror.
	if len(sum.SentByHour) != 24 {
		t.Fatalf("sent_by_hour len = %d, want 24", len(sum.SentByHour))
	}
	bucketSum := 0
	for _, v := range sum.SentByHour {
		bucketSum += v
	}
	if bucketSum != sum.ByDecision[DecisionSent]+sum.ByDecision[DecisionPartial] {
		t.Errorf("sent_by_hour sum = %d, want sent+partial %d (%v)", bucketSum,
			sum.ByDecision[DecisionSent]+sum.ByDecision[DecisionPartial], sum.SentByHour)
	}
	if sum.SentByHour[23] != 1 {
		t.Errorf("sent_by_hour[23] = %d, want 1 (just sent)", sum.SentByHour[23])
	}
}
