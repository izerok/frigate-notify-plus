package notifier

import (
	"testing"
	"time"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
)

// WS-C routing extensions: max_threat, rule enable/disable, the
// no_match policy, semantic-trigger matching, and the guarantee that a
// config written before these fields existed routes exactly as before.

func threatEvents(level string) []models.Event {
	ev := models.Event{Camera: "front_door", Label: "person"}
	ev.Extra.GenAIThreatLevel = level
	return []models.Event{ev}
}

func triggerEvent(name string, score float64) []models.Event {
	ev := models.Event{Camera: "front_door", Label: "person"}
	ev.Extra.TriggerName = name
	ev.Extra.TriggerScore = score
	return []models.Event{ev}
}

func TestRuleMatchesMaxThreat(t *testing.T) {
	lowOnly := models.RoutingRule{Name: "low only", MaxThreat: models.IntPtr(0)}
	band := models.RoutingRule{Name: "band", MinThreat: models.IntPtr(1), MaxThreat: models.IntPtr(1)}
	cases := []struct {
		name   string
		rule   models.RoutingRule
		events []models.Event
		want   bool
	}{
		{"max 0 matches known Normal", lowOnly, threatEvents("Normal"), true},
		{"max 0 rejects Suspicious", lowOnly, threatEvents("Suspicious"), false},
		{"max 0 rejects Critical", lowOnly, threatEvents("Critical"), false},
		// Unknown threat is not Normal: a capped rule must not swallow
		// an event GenAI has not judged yet.
		{"max 0 rejects unknown threat", lowOnly, threatEvents(""), false},
		{"band matches Suspicious", band, threatEvents("Suspicious"), true},
		{"band rejects Normal", band, threatEvents("Normal"), false},
		{"band rejects Critical", band, threatEvents("Critical"), false},
		{"band rejects unknown", band, threatEvents(""), false},
		// Pre-WS-C behaviour is untouched: min_threat 0 with unknown
		// threat matched before (unknown counted as 0) and still does.
		{"min 0 still matches unknown (old behaviour)", models.RoutingRule{MinThreat: models.IntPtr(0)}, threatEvents(""), true},
		{"min 1 still rejects unknown", models.RoutingRule{MinThreat: models.IntPtr(1)}, threatEvents(""), false},
		{"no threat fields match unknown", models.RoutingRule{}, threatEvents(""), true},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			if got := ruleMatches(tc.rule, tc.events); got != tc.want {
				t.Errorf("ruleMatches(%+v) = %v, want %v", tc.rule, got, tc.want)
			}
		})
	}
}

func TestRuleMatchesDisabledAndTrigger(t *testing.T) {
	ordinary := threatEvents("")
	trigger := triggerEvent("delivery_person", 0.9)
	triggerRule := models.RoutingRule{
		Name: "delivery", Triggers: []string{"delivery_person"},
		MinTriggerScore: models.FloatPtr(0.7),
	}
	cases := []struct {
		name   string
		rule   models.RoutingRule
		events []models.Event
		want   bool
	}{
		{"disabled rule never matches", models.RoutingRule{Enabled: models.BoolPtr(false)}, ordinary, false},
		{"enabled true matches", models.RoutingRule{Enabled: models.BoolPtr(true)}, ordinary, true},
		{"trigger rule matches its trigger", triggerRule, trigger, true},
		{"trigger rule ignores ordinary alert", triggerRule, ordinary, false},
		{"ordinary rule ignores trigger alert", models.RoutingRule{}, trigger, false},
		{"trigger below min score", triggerRule, triggerEvent("delivery_person", 0.5), false},
		{"trigger at min score", triggerRule, triggerEvent("delivery_person", 0.7), true},
		{"other trigger name", triggerRule, triggerEvent("package_left", 0.99), false},
		{"trigger rule still applies camera condition",
			models.RoutingRule{Triggers: []string{"delivery_person"}, Cameras: []string{"garage"}}, trigger, false},
		{"disabled trigger rule", models.RoutingRule{
			Enabled: models.BoolPtr(false), Triggers: []string{"delivery_person"}}, trigger, false},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			if got := ruleMatches(tc.rule, tc.events); got != tc.want {
				t.Errorf("ruleMatches(%+v) = %v, want %v", tc.rule, got, tc.want)
			}
		})
	}
}

func TestApplyRoutingNoMatchPolicy(t *testing.T) {
	senders := setupRouting(t)
	frontDoor := []models.Event{{Camera: "front_door", Label: "person"}}
	otherCamRule := models.RoutingRule{
		Name: "garage only", Cameras: []string{"garage"},
		Targets: []models.RoutingTarget{{Provider: "webhook", Index: models.IntPtr(0)}},
	}

	t.Run("absent no_match keeps all (old behaviour)", func(t *testing.T) {
		config.ConfigData.Alerts.Routing = models.Routing{Rules: []models.RoutingRule{otherCamRule}}
		kept, explain := applyRoutingExplain(senders, frontDoor)
		if len(kept) != 3 || explain.NoMatch != "all" {
			t.Errorf("kept=%v no_match=%q, want 3 senders and all", senderKeys(kept), explain.NoMatch)
		}
	})

	t.Run("no_match none is strict", func(t *testing.T) {
		config.ConfigData.Alerts.Routing = models.Routing{NoMatch: "none", Rules: []models.RoutingRule{otherCamRule}}
		kept, explain := applyRoutingExplain(senders, frontDoor)
		if len(kept) != 0 || explain.NoMatch != "none" || len(explain.Targets) != 0 {
			t.Errorf("kept=%v explain=%+v, want nobody and no_match=none", senderKeys(kept), explain)
		}
	})

	t.Run("no_match none still sends on a match", func(t *testing.T) {
		rule := otherCamRule
		rule.Cameras = []string{"front_door"}
		config.ConfigData.Alerts.Routing = models.Routing{NoMatch: "none", Rules: []models.RoutingRule{rule}}
		kept, explain := applyRoutingExplain(senders, frontDoor)
		if len(kept) != 1 || explain.NoMatch != "" || len(explain.MatchedRules) != 1 {
			t.Errorf("kept=%v explain=%+v, want webhook#0 matched", senderKeys(kept), explain)
		}
	})

	t.Run("all rules disabled restores plain delivery even under none", func(t *testing.T) {
		rule := otherCamRule
		rule.Enabled = models.BoolPtr(false)
		config.ConfigData.Alerts.Routing = models.Routing{NoMatch: "none", Rules: []models.RoutingRule{rule}}
		kept, explain := applyRoutingExplain(senders, frontDoor)
		if len(kept) != 3 || explain.NoMatch != "" {
			t.Errorf("kept=%v explain=%+v, want all 3, no policy applied", senderKeys(kept), explain)
		}
	})

	t.Run("explain carries trigger and threat knowledge", func(t *testing.T) {
		config.ConfigData.Alerts.Routing = models.Routing{Rules: []models.RoutingRule{{
			Name: "delivery", Triggers: []string{"delivery_person"},
			Targets: []models.RoutingTarget{{Provider: "ntfy", Index: models.IntPtr(-1)}},
		}}}
		kept, explain := applyRoutingExplain(senders, triggerEvent("delivery_person", 0.9))
		if len(kept) != 1 || kept[0].name != "ntfy" {
			t.Errorf("kept=%v, want [ntfy#0]", senderKeys(kept))
		}
		if explain.Trigger != "delivery_person" || explain.TriggerScore != 0.9 || explain.ThreatKnown {
			t.Errorf("explain=%+v, want trigger recorded, threat unknown", explain)
		}
	})
}

// TestOldConfigRoutingUnchanged pins the migration contract: rules
// written before WS-C (no enabled/max_threat/triggers, no no_match)
// route exactly as they did — match narrows, no match falls back to
// every eligible sender.
func TestOldConfigRoutingUnchanged(t *testing.T) {
	senders := setupRouting(t)
	config.ConfigData.Alerts.Routing = models.Routing{Rules: []models.RoutingRule{
		{Name: "front door", Cameras: []string{"front_door"}, MinThreat: models.IntPtr(-1),
			Targets: []models.RoutingTarget{{Provider: "webhook", Index: models.IntPtr(0)}}},
	}}
	if got := applyRouting(senders, []models.Event{{Camera: "front_door"}}); len(got) != 1 {
		t.Errorf("matching old rule kept %v, want 1", senderKeys(got))
	}
	if got := applyRouting(senders, []models.Event{{Camera: "garage"}}); len(got) != 3 {
		t.Errorf("non-matching old rule kept %v, want all 3 (fallback)", senderKeys(got))
	}
	if config.ConfigData.Alerts.Routing.NoMatchOrDefault() != "all" ||
		config.ConfigData.Alerts.Routing.SemanticTriggersEnabled() {
		t.Error("absent no_match / semantic_triggers must default to all / off")
	}
}

// TestTriggerAlertFunnel walks SendTriggerAlert end to end: no rule
// claiming the trigger suppresses it with trigger_no_rule even though
// no_match defaults to all; a claiming rule delivers and the ledger
// entry explains the hit.
func TestTriggerAlertFunnel(t *testing.T) {
	posts := gateSetup(t)
	config.ConfigData.Alerts.General.Cooldown = 0

	ev := models.Event{Camera: "front_door", ID: "trig-1", Label: "person"}
	ev.Extra.TriggerName = "delivery_person"
	ev.Extra.TriggerScore = 0.9

	// No rules at all: suppressed, nothing posted.
	SendTriggerAlert([]models.Event{ev})
	drainPosts(t, posts)
	h := History()
	if len(h) != 1 || h[0].Kind != KindTrigger || h[0].Decision != DecisionSuppressed ||
		h[0].ReasonCode != ReasonTriggerNoRule {
		t.Fatalf("history = %+v, want one suppressed trigger entry", h)
	}
	if h[0].Routing == nil || h[0].Routing.Trigger != "delivery_person" || h[0].Routing.TriggerScore != 0.9 {
		t.Errorf("routing explain = %+v, want trigger recorded", h[0].Routing)
	}

	// A rule naming the trigger delivers to its target only.
	config.ConfigData.Alerts.Routing = models.Routing{
		SemanticTriggers: models.SemanticTriggers{Enabled: models.BoolPtr(true)},
		Rules: []models.RoutingRule{{
			Name: "delivery to webhook", Triggers: []string{"delivery_person"},
			MinTriggerScore: models.FloatPtr(0.7),
			Targets:         []models.RoutingTarget{{Provider: "webhook", Index: models.IntPtr(0)}},
		}},
	}
	ev.ID = "trig-2"
	SendTriggerAlert([]models.Event{ev})
	waitPosts(t, posts, 1)
	deadline := time.Now().Add(5 * time.Second)
	for {
		h = History()
		if len(h) >= 2 && h[0].Decision == DecisionSent {
			break
		}
		if time.Now().After(deadline) {
			t.Fatalf("history = %+v, want sent trigger entry on top", h)
		}
		time.Sleep(20 * time.Millisecond)
	}
	if h[0].Kind != KindTrigger || h[0].Routing == nil ||
		len(h[0].Routing.MatchedRules) != 1 || h[0].Routing.MatchedRules[0] != "delivery to webhook" {
		t.Errorf("sent entry = %+v routing=%+v, want matched rule explained", h[0], h[0].Routing)
	}
}

// TestHeldReleaseReRoutesWithKnownThreat: at hold time the threat is
// unknown, so the max_threat rule cannot match and the alert falls back
// to every profile (webhook#0 holds). When GenAI judges the event
// Normal, the rule matches and targets only webhook#1 — the held
// profile is re-routed out at release and the ledger says why.
func TestHeldReleaseReRoutesWithKnownThreat(t *testing.T) {
	cap := setupGenAIWait(t)
	config.ConfigData.Alerts.Routing = models.Routing{Rules: []models.RoutingRule{{
		Name: "low threat to immediate only", MaxThreat: models.IntPtr(0),
		Targets: []models.RoutingTarget{{Provider: "webhook", Index: models.IntPtr(1)}},
	}}}

	SendAlert([]models.Event{genaiWaitEvent("rev-reroute")})
	cap.waitCount(t, "now", 1)
	if !HasHeld("rev-reroute") {
		t.Fatal("hold not registered")
	}

	SendAlert([]models.Event{genaiUpdateEvent("rev-reroute")}) // Normal threat
	cap.waitCount(t, "now", 2)                                 // immediate profile update
	deadline := time.Now().Add(5 * time.Second)
	for HasHeld("rev-reroute") && time.Now().Before(deadline) {
		time.Sleep(10 * time.Millisecond)
	}
	if HasHeld("rev-reroute") {
		t.Fatal("hold not claimed on release")
	}
	// Give a wrongly-released held send a chance to land, then assert none.
	time.Sleep(300 * time.Millisecond)
	if got := cap.count("held"); got != 0 {
		t.Fatalf("held profile delivered %d times after re-route out, want 0", got)
	}
	var drop *HistoryEntry
	for i, e := range History() {
		if e.Kind == KindHeld && e.ReasonCode == ReasonRoutingNoTarget {
			drop = &History()[i]
			break
		}
	}
	if drop == nil {
		t.Fatalf("no held routing_no_target ledger entry; history=%+v", History())
	}
	if drop.Routing == nil || len(drop.Routing.MatchedRules) != 1 ||
		drop.Routing.MatchedRules[0] != "low threat to immediate only" || !drop.Routing.ThreatKnown {
		t.Errorf("drop routing explain = %+v, want matched max_threat rule, threat known", drop.Routing)
	}
}
