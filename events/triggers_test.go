package events

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"testing"
	"time"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
	"github.com/izerok/frigate-notify-plus/notifier"
)

// triggerSetup points the config at a mock Frigate event API and resets
// the dedup window and ledger. Semantic triggers start enabled; the
// webhook profile is the only channel, reached through a trigger rule.
func triggerSetup(t *testing.T) (posts chan struct{}) {
	t.Helper()
	orig := config.ConfigData
	t.Cleanup(func() { config.ConfigData = orig })

	posts = make(chan struct{}, 16)
	hook := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		posts <- struct{}{}
		w.WriteHeader(http.StatusOK)
	}))
	t.Cleanup(hook.Close)
	frigate := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/api/events/evt-missing" {
			http.NotFound(w, r)
			return
		}
		json.NewEncoder(w).Encode(map[string]any{
			"id": "evt-1", "camera": "front_door", "label": "person",
			"has_snapshot": false, "start_time": 1763790000.0,
			"data": map[string]any{"top_score": 0.91},
		})
	}))
	t.Cleanup(frigate.Close)

	config.ConfigData = config.Config{
		Frigate: models.Frigate{Server: frigate.URL},
		Alerts: models.Alerts{
			Webhook: []models.Webhook{{
				AlertCommon: models.AlertCommon{Enabled: true},
				Server:      hook.URL, Method: "POST",
			}},
			Routing: models.Routing{
				SemanticTriggers: models.SemanticTriggers{Enabled: models.BoolPtr(true)},
				Rules: []models.RoutingRule{{
					Name: "delivery", Triggers: []string{"delivery_person"},
					MinTriggerScore: models.FloatPtr(0.7),
					Targets:         []models.RoutingTarget{{Provider: "webhook", Index: models.IntPtr(0)}},
				}},
			},
		},
	}
	triggerSeenMu.Lock()
	triggerSeen = make(map[string]time.Time)
	triggerSeenMu.Unlock()
	notifier.ClearHistory()
	t.Cleanup(notifier.ClearHistory)
	return posts
}

func waitTriggerEntry(t *testing.T, reason string) notifier.HistoryEntry {
	t.Helper()
	deadline := time.Now().Add(5 * time.Second)
	for {
		for _, e := range notifier.History() {
			if e.Kind == notifier.KindTrigger && e.ReasonCode == reason {
				return e
			}
		}
		if time.Now().After(deadline) {
			t.Fatalf("no trigger ledger entry with reason %q; history=%+v", reason, notifier.History())
		}
		time.Sleep(20 * time.Millisecond)
	}
}

func TestProcessTriggerDisabledIgnores(t *testing.T) {
	posts := triggerSetup(t)
	config.ConfigData.Alerts.Routing.SemanticTriggers.Enabled = models.BoolPtr(false)
	processTrigger([]byte(`{"name":"delivery_person","camera":"front_door","event_id":"evt-1","type":"semantic","score":0.9}`))
	select {
	case <-posts:
		t.Fatal("disabled semantic triggers must not notify")
	case <-time.After(300 * time.Millisecond):
	}
	// Other tests' async ledger entries may still land; only a
	// trigger entry would prove this payload was processed.
	for _, e := range notifier.History() {
		if e.Kind == notifier.KindTrigger {
			t.Errorf("history = %+v, want no trigger entry while disabled", e)
		}
	}
}

func TestProcessTriggerDeliversAndDedups(t *testing.T) {
	posts := triggerSetup(t)
	payload := []byte(`{"name":"delivery_person","camera":"front_door","event_id":"evt-1","type":"semantic","score":0.9}`)
	processTrigger(payload)
	select {
	case <-posts:
	case <-time.After(5 * time.Second):
		t.Fatal("trigger alert was not delivered")
	}
	sent := waitTriggerEntry(t, "")
	if sent.Decision != notifier.DecisionSent || sent.Routing == nil ||
		len(sent.Routing.MatchedRules) != 1 || sent.Routing.Trigger != "delivery_person" {
		t.Errorf("sent entry = %+v routing=%+v", sent, sent.Routing)
	}

	// Same (trigger, event) again inside the window: duplicate, no post.
	processTrigger(payload)
	dup := waitTriggerEntry(t, notifier.ReasonTriggerDuplicate)
	if dup.Decision != notifier.DecisionSuppressed {
		t.Errorf("duplicate entry = %+v, want suppressed", dup)
	}
	select {
	case <-posts:
		t.Fatal("duplicate trigger must not notify again")
	case <-time.After(300 * time.Millisecond):
	}
}

func TestProcessTriggerNoRuleAndMissingEvent(t *testing.T) {
	triggerSetup(t)
	// Unknown trigger name: fetched fine, but no rule claims it.
	processTrigger([]byte(`{"name":"package_left","camera":"front_door","event_id":"evt-1","type":"semantic","score":0.95}`))
	e := waitTriggerEntry(t, notifier.ReasonTriggerNoRule)
	if e.Routing == nil || e.Routing.Trigger != "package_left" {
		t.Errorf("no-rule entry routing = %+v", e.Routing)
	}
	// Below the rule's minimum score: also no rule.
	processTrigger([]byte(`{"name":"delivery_person","camera":"front_door","event_id":"evt-2","type":"semantic","score":0.4}`))
	waitTriggerEntry(t, notifier.ReasonTriggerNoRule)
	// Event the Frigate API does not have: recorded, not sent.
	processTrigger([]byte(`{"name":"delivery_person","camera":"front_door","event_id":"evt-missing","type":"semantic","score":0.9}`))
	waitTriggerEntry(t, notifier.ReasonTriggerEventMissing)
}

func TestClaimTriggerWindow(t *testing.T) {
	triggerSeenMu.Lock()
	triggerSeen = make(map[string]time.Time)
	triggerSeenMu.Unlock()
	now := time.Now()
	origNow := triggerNowFn
	triggerNowFn = func() time.Time { return now }
	t.Cleanup(func() { triggerNowFn = origNow })

	if !claimTrigger("a", "evt-1") {
		t.Fatal("first claim must win")
	}
	if claimTrigger("a", "evt-1") {
		t.Fatal("second claim inside window must lose")
	}
	if !claimTrigger("b", "evt-1") || !claimTrigger("a", "evt-2") {
		t.Fatal("different trigger or event must claim independently")
	}
	now = now.Add(triggerDedupTTL + time.Second)
	if !claimTrigger("a", "evt-1") {
		t.Fatal("claim after the window must win again")
	}
}
