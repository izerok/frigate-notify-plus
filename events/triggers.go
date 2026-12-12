package events

import (
	"encoding/json"
	"fmt"
	"strings"
	"sync"
	"time"

	"github.com/rs/zerolog/log"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
	"github.com/izerok/frigate-notify-plus/notifier"
	"github.com/izerok/frigate-notify-plus/util"
)

// Frigate semantic triggers arrive on {topic_prefix}/triggers as
// {name, camera, event_id, type, score}: a named GenAI judgement about
// one tracked event. Consumption is off by default and strict when on:
// the trigger alert only sends through a routing rule that lists the
// trigger name (see notifier rule matching), so enabling it can never
// double-notify next to the review alert for the same event. Every
// decision — sent, no rule, duplicate, missing event — lands in the
// delivery ledger as kind=trigger.

// triggerDedupTTL bounds how long one (trigger, event) pair is
// remembered. Frigate may republish a trigger while the event is live;
// one notification per pair per window is the contract.
const triggerDedupTTL = 10 * time.Minute

var (
	triggerSeenMu sync.Mutex
	triggerSeen   = make(map[string]time.Time)
	triggerNowFn  = time.Now // test seam
)

// claimTrigger records (name, eventID) and reports whether this is the
// first sighting inside the dedup window.
func claimTrigger(name, eventID string) bool {
	now := triggerNowFn()
	key := name + "\x00" + eventID
	triggerSeenMu.Lock()
	defer triggerSeenMu.Unlock()
	for k, at := range triggerSeen {
		if now.Sub(at) > triggerDedupTTL {
			delete(triggerSeen, k)
		}
	}
	if _, seen := triggerSeen[key]; seen {
		return false
	}
	triggerSeen[key] = now
	return true
}

// processTrigger handles one {prefix}/triggers payload.
func processTrigger(payload []byte) {
	if !config.ConfigData.Alerts.Routing.SemanticTriggersEnabled() {
		log.Debug().Msg("Semantic trigger received but semantic_triggers.enabled is off, ignoring")
		return
	}
	var trigger models.MQTTTrigger
	if err := json.Unmarshal(payload, &trigger); err != nil {
		log.Warn().Err(err).Msg("Could not parse semantic trigger payload")
		return
	}
	if trigger.Name == "" || trigger.EventID == "" {
		log.Warn().
			Str("trigger", trigger.Name).
			Str("event_id", trigger.EventID).
			Msg("Semantic trigger without name or event_id, ignoring")
		return
	}
	log.Info().
		Str("trigger", trigger.Name).
		Str("camera", trigger.Camera).
		Str("event_id", trigger.EventID).
		Float64("score", trigger.Score).
		Msg("Semantic trigger received")

	lead := models.Event{ID: trigger.EventID, Camera: trigger.Camera}
	lead.Extra.TriggerName = trigger.Name
	lead.Extra.TriggerScore = trigger.Score
	explain := &notifier.RoutingExplain{Trigger: trigger.Name, TriggerScore: trigger.Score}
	args := map[string]string{
		"trigger":       trigger.Name,
		"trigger_score": fmt.Sprintf("%.3f", trigger.Score),
	}

	if !claimTrigger(trigger.Name, trigger.EventID) {
		log.Info().
			Str("trigger", trigger.Name).
			Str("event_id", trigger.EventID).
			Str("reason_code", notifier.ReasonTriggerDuplicate).
			Msg("Semantic trigger dropped - duplicate within dedup window")
		notifier.RecordSuppressedKind(lead, notifier.KindTrigger, notifier.ReasonTriggerDuplicate, args,
			[]notifier.GateOutcome{{Gate: "trigger", Outcome: notifier.GateDrop, Detail: notifier.ReasonTriggerDuplicate}},
			explain)
		return
	}

	event, err := fetchTriggerEvent(trigger)
	if err != nil {
		log.Warn().
			Err(err).
			Str("trigger", trigger.Name).
			Str("event_id", trigger.EventID).
			Str("reason_code", notifier.ReasonTriggerEventMissing).
			Msg("Semantic trigger dropped - event detail unavailable")
		args["error"] = err.Error()
		notifier.RecordSuppressedKind(lead, notifier.KindTrigger, notifier.ReasonTriggerEventMissing, args,
			[]notifier.GateOutcome{{Gate: "trigger", Outcome: notifier.GateDrop, Detail: notifier.ReasonTriggerEventMissing}},
			explain)
		return
	}
	event.Extra.TriggerName = trigger.Name
	event.Extra.TriggerScore = trigger.Score
	if event.Camera == "" {
		event.Camera = trigger.Camera
	}
	if event.TopScore == 0 {
		event.TopScore = event.Data.TopScore
	}
	config.Internal.Status.LastEvent = time.Now()
	// Same funnel as every alert: switches, mutes, cooldown, hourly cap
	// and routing all apply. The event-layer filters (quiet hours, zone
	// and label allow/block) deliberately do not: a trigger rule naming
	// this trigger is already the explicit opt-in, and its camera /
	// label / zone / score conditions are the filter.
	notifier.SendTriggerAlert([]models.Event{event})
}

// fetchTriggerEvent loads the tracked event a trigger refers to from the
// Frigate API, the same detail fetch the events-mode recheck uses.
func fetchTriggerEvent(trigger models.MQTTTrigger) (models.Event, error) {
	url := strings.TrimSuffix(config.ConfigData.Frigate.Server, "/") + "/api/events/" + trigger.EventID
	response, err := util.HTTPGet(url, config.ConfigData.Frigate.Insecure, "", config.ConfigData.Frigate.Headers...)
	if err != nil {
		return models.Event{}, err
	}
	var event models.Event
	if err := json.Unmarshal(response, &event); err != nil {
		return models.Event{}, err
	}
	if event.ID == "" {
		return models.Event{}, fmt.Errorf("frigate returned no event for %s", trigger.EventID)
	}
	return event, nil
}
