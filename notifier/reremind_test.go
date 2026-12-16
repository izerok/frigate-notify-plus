package notifier

import (
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
)

// setupReremind enables Critical re-reminders (10m, max 2) with a
// recording dispatch seam whose outcome the test controls.
func setupReremind(t *testing.T) *[]string {
	t.Helper()
	origConfig := config.ConfigData
	origDispatch := reremindDispatch
	t.Cleanup(func() {
		config.ConfigData = origConfig
		reremindDispatch = origDispatch
		clearRereminds()
		ClearHistory()
		actionsMu.Lock()
		ackByReview = map[string]ackRecord{}
		actionsMu.Unlock()
		UnmuteCamera("front_door")
		UnmuteGlobal()
	})
	config.ConfigData = config.Config{Alerts: models.Alerts{General: models.General{
		ThreatReremind: models.ThreatReremind{
			Enabled:         models.BoolPtr(true),
			IntervalMinutes: models.IntPtr(10),
			MaxReminders:    models.IntPtr(2),
		},
	}}}
	clearRereminds()
	ClearHistory()
	var dispatched []string
	reremindDispatch = func(events []models.Event, n, max int, onOutcome func(string)) {
		dispatched = append(dispatched, events[0].Extra.GenAITitle)
		onOutcome(DecisionSent)
	}
	return &dispatched
}

func criticalEvent(reviewID string) []models.Event {
	return []models.Event{{
		ID: "evt1", Camera: "front_door", Label: "person",
		Extra: models.ExtraFields{
			ReviewID: reviewID, GenAITitle: "有人在门口",
			GenAIThreatLevel: "Critical",
		},
	}}
}

func TestReremindArmGates(t *testing.T) {
	setupReremind(t)
	// Suspicious never arms.
	ev := criticalEvent("rev-susp")
	ev[0].Extra.GenAIThreatLevel = "Suspicious"
	armReremindIfNeeded(ev)
	if activeRereminds() != 0 {
		t.Fatal("suspicious armed a chain")
	}
	// Disabled never arms.
	config.ConfigData.Alerts.General.ThreatReremind.Enabled = models.BoolPtr(false)
	armReremindIfNeeded(criticalEvent("rev-off"))
	if activeRereminds() != 0 {
		t.Fatal("disabled armed a chain")
	}
	config.ConfigData.Alerts.General.ThreatReremind.Enabled = models.BoolPtr(true)
	// Critical arms once; a second Critical update does not re-arm.
	armReremindIfNeeded(criticalEvent("rev-1"))
	armReremindIfNeeded(criticalEvent("rev-1"))
	if activeRereminds() != 1 {
		t.Fatalf("chains = %d, want 1", activeRereminds())
	}
	// Acked review never arms.
	if _, err := ApplyAction(Action{Kind: ActionAck, ReviewID: "rev-acked", Camera: "front_door"}, "console"); err != nil {
		t.Fatal(err)
	}
	armReremindIfNeeded(criticalEvent("rev-acked"))
	if activeRereminds() != 1 {
		t.Fatal("acked review armed a chain")
	}
}

func TestReremindFireUntilExhausted(t *testing.T) {
	dispatched := setupReremind(t)
	armReremindIfNeeded(criticalEvent("rev-1"))
	fireReremind("rev-1")
	if len(*dispatched) != 1 || !strings.Contains((*dispatched)[0], "1/2") {
		t.Fatalf("first repeat = %v", *dispatched)
	}
	if activeRereminds() != 1 {
		t.Fatal("chain ended after first repeat")
	}
	fireReremind("rev-1")
	if len(*dispatched) != 2 || !strings.Contains((*dispatched)[1], "2/2") {
		t.Fatalf("second repeat = %v", *dispatched)
	}
	if activeRereminds() != 0 {
		t.Fatal("chain not exhausted at max")
	}
	fireReremind("rev-1")
	if len(*dispatched) != 2 {
		t.Fatal("repeat fired after exhaustion")
	}
}

func TestReremindAckAndMuteStop(t *testing.T) {
	dispatched := setupReremind(t)
	armReremindIfNeeded(criticalEvent("rev-ack"))
	if _, err := ApplyAction(Action{Kind: ActionAck, ReviewID: "rev-ack", Camera: "front_door"}, "telegram"); err != nil {
		t.Fatal(err)
	}
	if activeRereminds() != 0 {
		t.Fatal("ack did not cancel the chain")
	}
	fireReremind("rev-ack")
	if len(*dispatched) != 0 {
		t.Fatal("repeat fired after ack")
	}

	// Mute applied outside the action layer (console mute API) is
	// caught at fire time and recorded as a suppressed reremind.
	armReremindIfNeeded(criticalEvent("rev-mute"))
	if _, err := MuteCamera("front_door", 60); err != nil {
		t.Fatal(err)
	}
	fireReremind("rev-mute")
	if len(*dispatched) != 0 || activeRereminds() != 0 {
		t.Fatal("muted chain fired or survived")
	}
	found := false
	for _, e := range History() {
		if e.Kind == KindReremind && e.ReasonCode == ReasonMutedCamera {
			found = true
		}
	}
	if !found {
		t.Fatal("no suppressed reremind ledger entry for mute stop")
	}
}

func TestReremindGateDropAndDisableStop(t *testing.T) {
	setupReremind(t)
	reremindDispatch = func(events []models.Event, n, max int, onOutcome func(string)) {
		onOutcome(DecisionSuppressed)
	}
	armReremindIfNeeded(criticalEvent("rev-drop"))
	fireReremind("rev-drop")
	if activeRereminds() != 0 {
		t.Fatal("gate-dropped repeat kept the chain alive")
	}

	armReremindIfNeeded(criticalEvent("rev-off"))
	config.ConfigData.Alerts.General.ThreatReremind.Enabled = models.BoolPtr(false)
	fireReremind("rev-off")
	if activeRereminds() != 0 {
		t.Fatal("disabled-at-fire chain survived")
	}
	found := false
	for _, e := range History() {
		if e.Kind == KindReremind && e.ReasonCode == ReasonReremindOff {
			found = true
		}
	}
	if !found {
		t.Fatal("no reremind_disabled ledger entry")
	}
}

func TestReremindGlobalRateCapAndChainCap(t *testing.T) {
	dispatched := setupReremind(t)
	armReremindIfNeeded(criticalEvent("rev-cap"))
	reremindMu.Lock()
	for i := 0; i < maxReremindPerHour; i++ {
		reremindSentAt = append(reremindSentAt, time.Now())
	}
	reremindMu.Unlock()
	fireReremind("rev-cap")
	if len(*dispatched) != 0 || activeRereminds() != 0 {
		t.Fatal("rate-capped chain fired or survived")
	}

	clearRereminds()
	for i := 0; i < maxReremindChains+3; i++ {
		armReremindIfNeeded(criticalEvent("rev-many-" + string(rune('a'+i))))
	}
	if activeRereminds() != maxReremindChains {
		t.Fatalf("chains = %d, want cap %d", activeRereminds(), maxReremindChains)
	}
}

// TestReremindEndToEnd drives the real funnel: a delivered Critical
// alert arms the chain, and firing it sends a fresh webhook alert
// recorded as kind=reremind.
func TestReremindEndToEnd(t *testing.T) {
	posts := make(chan WebhookPayload, 10)
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		body, _ := io.ReadAll(r.Body)
		var payload WebhookPayload
		_ = json.Unmarshal(body, &payload)
		w.WriteHeader(http.StatusOK)
		posts <- payload
	}))
	defer srv.Close()

	origConfig := config.ConfigData
	origStatus := config.Internal.Status.Notifications.Webhook
	t.Cleanup(func() {
		config.ConfigData = origConfig
		config.Internal.Status.Notifications.Webhook = origStatus
		clearRereminds()
		ClearHistory()
		hourlyCap.reset()
		notificationCooldown = cooldownTracker{}
		visitMerge = visitTracker{}
	})
	config.ConfigData = config.Config{Alerts: models.Alerts{
		General: models.General{
			MaxSnapRetry: 1,
			ThreatReremind: models.ThreatReremind{
				Enabled:         models.BoolPtr(true),
				IntervalMinutes: models.IntPtr(10),
				MaxReminders:    models.IntPtr(2),
			},
		},
		Webhook: []models.Webhook{
			{AlertCommon: models.AlertCommon{Enabled: true}, Server: srv.URL, Method: "POST"},
		},
	}}
	config.Internal.Status.Notifications.Webhook = make([]models.NotifierStatus, 1)
	clearRereminds()
	ClearHistory()
	hourlyCap.reset()
	notificationCooldown = cooldownTracker{}
	visitMerge = visitTracker{}

	SendAlert(criticalEvent("rev-e2e"))
	select {
	case <-posts:
	case <-time.After(5 * time.Second):
		t.Fatal("initial alert not delivered")
	}
	deadline := time.Now().Add(5 * time.Second)
	for activeRereminds() != 1 && time.Now().Before(deadline) {
		time.Sleep(10 * time.Millisecond)
	}
	if activeRereminds() != 1 {
		t.Fatal("delivered Critical alert did not arm a chain")
	}

	fireReremind("rev-e2e")
	select {
	case p := <-posts:
		if p.GenAI == nil || !strings.Contains(p.GenAI.Title, "1/2") {
			t.Fatalf("repeat payload lacks counter: %+v", p)
		}
	case <-time.After(5 * time.Second):
		t.Fatal("repeat not delivered")
	}
	deadline = time.Now().Add(5 * time.Second)
	for time.Now().Before(deadline) {
		found := false
		for _, e := range History() {
			if e.Kind == KindReremind && e.DetailCode == "threat_reremind" && e.Decision == DecisionSent {
				found = true
			}
		}
		if found {
			return
		}
		time.Sleep(10 * time.Millisecond)
	}
	t.Fatal("no sent kind=reremind ledger entry")
}
