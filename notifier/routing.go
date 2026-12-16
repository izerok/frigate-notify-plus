package notifier

import (
	"slices"
	"strings"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
)

// threatLevel maps an event's GenAI threat level to a number: Normal 0,
// Suspicious 1, Critical 2. Events without GenAI data (or with an
// unrecognised level) are 0.
func threatLevel(event models.Event) int {
	switch event.Extra.GenAIThreatLevel {
	case "Critical":
		return 2
	case "Suspicious":
		return 1
	default:
		return 0
	}
}

// hasGenAI reports whether an event carries GenAI data.
func hasGenAI(event models.Event) bool {
	return event.Extra.GenAIThreatLevel != ""
}

// eventZones is every zone an event is associated with: current
// zones, the review's zone list, and zones the object entered during
// the event (events mode). Routing and per-provider zone filters
// match against the union — an object that passed through the
// driveway counts for a driveway rule even if it has since moved on.
// (The global zone allow/block filter deliberately keeps its
// current-zone, per-zone-alert semantics.)
func eventZones(event models.Event) []string {
	zones := slices.Clone(event.CurrentZones)
	for _, zone := range append(slices.Clone(event.Zones), event.EnteredZones...) {
		if !slices.Contains(zones, zone) {
			zones = append(zones, zone)
		}
	}
	return zones
}

// triggerOf returns the semantic trigger an alert came from, if any.
// Trigger alerts carry exactly one event; the scan keeps the helper
// honest for multi-detection reviews, which never carry a trigger.
func triggerOf(events []models.Event) (string, float64) {
	for _, event := range events {
		if event.Extra.TriggerName != "" {
			return event.Extra.TriggerName, event.Extra.TriggerScore
		}
	}
	return "", 0
}

// ruleMatches reports whether a routing rule matches a set of events. Every
// non-empty condition list must match (OR within a list); an empty list
// matches everything. A disabled rule never matches. Trigger rules and
// ordinary rules are disjoint: a rule listing triggers only matches a
// semantic-trigger alert naming one of them (at or above its minimum
// score), and a trigger alert never matches a rule without triggers —
// that separation is what stops a trigger from double-notifying on top
// of the review alert for the same event. MinThreat -1 always passes,
// otherwise the highest threat level across the events must reach it
// (unknown threat counts as 0, as it always has). MaxThreat -1 means no
// cap; a capped rule additionally requires a known threat at or below
// the cap, so "low threat only" never swallows an event GenAI has not
// judged yet.
func ruleMatches(rule models.RoutingRule, events []models.Event) bool {
	if !rule.EnabledOrDefault() {
		return false
	}
	triggerName, triggerScore := triggerOf(events)
	if len(rule.Triggers) > 0 {
		if triggerName == "" || !slices.Contains(rule.Triggers, triggerName) {
			return false
		}
		if triggerScore < models.DerefFloat(rule.MinTriggerScore, 0) {
			return false
		}
	} else if triggerName != "" {
		return false
	}
	if len(rule.Cameras) > 0 {
		matched := false
		for _, event := range events {
			if slices.Contains(rule.Cameras, event.Camera) {
				matched = true
				break
			}
		}
		if !matched {
			return false
		}
	}
	if len(rule.Labels) > 0 {
		matched := false
		for _, event := range events {
			if slices.Contains(rule.Labels, event.Label) {
				matched = true
				break
			}
		}
		if !matched {
			return false
		}
	}
	if len(rule.Zones) > 0 {
		matched := false
		for _, event := range events {
			for _, zone := range eventZones(event) {
				if slices.Contains(rule.Zones, zone) {
					matched = true
					break
				}
			}
			if matched {
				break
			}
		}
		if !matched {
			return false
		}
	}
	if len(rule.Sublabels) > 0 {
		matched := false
		for _, event := range events {
			if slices.Contains(rule.Sublabels, event.SubLabel) {
				matched = true
				break
			}
		}
		if !matched {
			return false
		}
	}
	minThreat := models.DerefInt(rule.MinThreat, -1)
	maxThreat := models.DerefInt(rule.MaxThreat, -1)
	if minThreat != -1 || maxThreat != -1 {
		level := 0
		known := false
		for _, event := range events {
			if hasGenAI(event) {
				known = true
				if l := threatLevel(event); l > level {
					level = l
				}
			}
		}
		if maxThreat != -1 && (!known || level > maxThreat) {
			return false
		}
		if minThreat != -1 && level < minThreat {
			return false
		}
	}
	return true
}

// applyRouting narrows the eligible senders to the targets of the matching
// routing rules. With no enabled rules configured, the senders are
// returned unchanged. When rules exist but none matches, the no_match
// policy decides: "all" (the default) returns every sender, as before
// v0.3.0; "none" returns nobody. A target with index -1 matches every
// profile of that provider.
func applyRouting(senders []alertSender, events []models.Event) []alertSender {
	kept, _ := applyRoutingExplain(senders, events)
	return kept
}

// applyRoutingExplain is applyRouting plus the ledger explanation: the
// event's threat level and whether it is known, the semantic trigger if
// any, the rules that matched (or the no-match policy that decided),
// and the target profiles the narrowing produced.
func applyRoutingExplain(senders []alertSender, events []models.Event) ([]alertSender, *RoutingExplain) {
	return applyRoutingExplainFor(config.ConfigData.Alerts.Routing, senders, events)
}

// applyRoutingExplainFor is applyRoutingExplain against an explicit
// routing config: the replay preview judges historical entries by the
// rules the user is about to save, not the live ones. Live behaviour
// is the wrapper above, unchanged.
func applyRoutingExplainFor(routing models.Routing, senders []alertSender, events []models.Event) ([]alertSender, *RoutingExplain) {
	explain := &RoutingExplain{}
	for _, event := range events {
		if level := threatLevel(event); level > explain.Threat {
			explain.Threat = level
		}
		if hasGenAI(event) {
			explain.ThreatKnown = true
		}
	}
	explain.Trigger, explain.TriggerScore = triggerOf(events)
	var rules []models.RoutingRule
	for _, rule := range routing.Rules {
		if rule.EnabledOrDefault() {
			rules = append(rules, rule)
		}
	}
	if len(rules) == 0 {
		// No enabled rules: routing does not narrow at all, whatever
		// no_match says — disabling every rule restores plain delivery
		// instead of silently swallowing alerts under strict routing.
		// (A trigger alert is still suppressed by the caller when no
		// rule matched it.)
		explain.Targets = senderKeyList(senders)
		return senders, explain
	}
	targets := make(map[notifMeta]bool)
	matched := false
	for _, rule := range rules {
		if !ruleMatches(rule, events) {
			continue
		}
		matched = true
		explain.MatchedRules = append(explain.MatchedRules, rule.Name)
		for _, target := range rule.Targets {
			targets[notifMeta{name: target.Provider, index: models.DerefInt(target.Index, -1)}] = true
		}
	}
	if !matched {
		explain.NoMatch = routing.NoMatchOrDefault()
		if explain.NoMatch == "none" {
			explain.Targets = nil
			return nil, explain
		}
		explain.Targets = senderKeyList(senders)
		return senders, explain
	}
	var kept []alertSender
	for _, sender := range senders {
		if targets[notifMeta{name: sender.name, index: sender.index}] ||
			targets[notifMeta{name: sender.name, index: -1}] {
			kept = append(kept, sender)
		}
	}
	explain.Targets = senderKeyList(kept)
	return kept, explain
}

// joinComma renders a rule-name list for ledger reason args.
func joinComma(items []string) string { return strings.Join(items, ",") }

// routingGateDetail is the one-line routing explanation the ledger gate
// chain shows: which rules matched and where they sent, or the no-match
// policy that decided.
func routingGateDetail(explain *RoutingExplain) string {
	if explain == nil {
		return ""
	}
	detail := "no rule matched, all eligible"
	if explain.NoMatch != "" {
		detail = "no rule matched, no_match=" + explain.NoMatch
	}
	if len(explain.MatchedRules) > 0 {
		detail = "matched " + joinComma(explain.MatchedRules) + " -> " + joinComma(explain.Targets)
	}
	if explain.Trigger != "" {
		detail = "trigger " + explain.Trigger + ": " + detail
	}
	return detail
}
