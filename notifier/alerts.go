package notifier

import (
	"bytes"
	"fmt"
	"io"
	"io/fs"
	"net/url"
	"os"
	"slices"
	"strings"
	"sync"
	"text/template"
	"time"

	"github.com/rs/zerolog/log"
	"golang.org/x/text/cases"
	"golang.org/x/text/language"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/controls"
	"github.com/izerok/frigate-notify-plus/models"
	"github.com/izerok/frigate-notify-plus/util"
)

// TemplateFiles holds the notification templates. main.go assigns the embedded
// templates here; it is an fs.FS interface (which embed.FS satisfies) so tests
// can supply an on-disk template directory instead.
var TemplateFiles fs.FS

// NotifCacheSet and NotifCacheGet are set by the events package to avoid circular imports.
// They provide access to the notification message ID cache.
var NotifCacheSet func(reviewID, provider, messageID string)
var NotifCacheGet func(reviewID, provider string) string

// ReviewNotifiedSet is set by the events package to mark a review as notified,
// recording the event its alert led with.
var ReviewNotifiedSet func(reviewID, eventID string)

// alertDeliveries holds the provider sends still running for a review's latest
// alert, so a GenAI update arriving meanwhile waits for them and edits the
// delivered message instead of sending a second alert.
var alertDeliveries sync.Map // review ID -> *sync.WaitGroup

type notifMeta struct {
	name  string
	index int
}

// sendOptions controls one sendAlert dispatch.
//
//   - bypassCooldown skips the cooldown reservation (manual tests and GenAI
//     escalations, which must not be dropped by an unrelated alert's cooldown).
//   - isTest marks a manual test: it also skips the mute gate and the hourly
//     cap, and the history entry is tagged "test".
//   - match narrows the dispatch to selected senders (targeted tests and
//     escalations); routing rules are only applied when match is nil.
//   - isEscalation records the dispatch as a GenAI escalation, not a plain
//     alert; skipEscalation stops an escalation dispatch from re-evaluating
//     the escalation rules.
type sendOptions struct {
	bypassCooldown bool
	isTest         bool
	match          func(alertSender) bool
	isEscalation   bool
	skipEscalation bool
	// heldOnly marks a GenAI update processed only to release
	// send_after_genai holds (update_notif off): no update goes to
	// non-held profiles and no escalation is evaluated.
	heldOnly bool
	// isTrigger marks a Frigate semantic-trigger alert. It goes through
	// the same gates as any alert, but routing is strict for it: only a
	// rule naming the trigger may send it, whatever no_match says, so a
	// trigger never double-notifies next to the review alert.
	isTrigger bool
	// testID, when set, records this dispatch's per-channel outcome
	// in the test registry (see test_outcome.go).
	testID string
	// isReremind marks a Critical re-reminder repeat (reremind.go):
	// fresh alert, kind=reremind, never arms another chain and never
	// escalates. reremindN/Max are the repeat counter for the ledger.
	isReremind  bool
	reremindN   int
	reremindMax int
	// onOutcome, when set, receives the final decision (sent /
	// partial / failed / suppressed) exactly once.
	onOutcome func(decision string)
}

// SendAlert forwards alert information to all enabled alerting methods.
func SendAlert(events []models.Event) {
	sendAlert(events, sendOptions{})
}

// SendTriggerAlert sends one Frigate semantic-trigger alert through the
// normal funnel (switches, mutes, cooldown and hourly cap all apply).
// The event must carry Extra.TriggerName / TriggerScore.
func SendTriggerAlert(events []models.Event) {
	sendAlert(events, sendOptions{isTrigger: true})
}

// SendGenAIHeldRelease processes a GenAI update only as the release
// trigger for send_after_genai holds, when update_notif is off and no
// update notification should go to the other profiles.
func SendGenAIHeldRelease(events []models.Event) {
	sendAlert(events, sendOptions{heldOnly: true})
}

// SendTestAlert sends a manual test through provider filters without consuming a cooldown.
func SendTestAlert(events []models.Event) {
	sendAlert(events, sendOptions{bypassCooldown: true, isTest: true})
}

// SendTestAlertTo sends a manual test to a single provider profile.
func SendTestAlertTo(events []models.Event, name string, index int) {
	sendAlert(events, sendOptions{bypassCooldown: true, isTest: true, match: func(s alertSender) bool { return s.name == name && s.index == index }})
}

// SendTestAlertToProvider sends a manual test to every profile of one provider.
func SendTestAlertToProvider(events []models.Event, name string) {
	sendAlert(events, sendOptions{bypassCooldown: true, isTest: true, match: func(s alertSender) bool { return s.name == name }})
}

func sendAlert(events []models.Event, opts sendOptions) {
	if len(events) == 0 {
		return
	}
	isGenAIUpdate := events[0].Extra.IsGenAIUpdate
	// Profiles held for this review (send_after_genai) receive the GenAI
	// update as their single notification via dispatchHeld, so they are
	// excluded from the normal update dispatch below. Peeked, not
	// claimed: if a gate drops this update, the hold survives until its
	// timeout fallback re-checks the gates.
	var heldKeys []heldSenderKey
	if isGenAIUpdate && !opts.isTest && !opts.isEscalation && opts.match == nil && events[0].Extra.ReviewID != "" {
		heldKeys = peekHeldKeys(events[0].Extra.ReviewID)
	}
	var deliveries sync.WaitGroup
	registered := false
	if events[0].Extra.ReviewID != "" {
		reviewID := events[0].Extra.ReviewID
		if isGenAIUpdate {
			awaitAlertDelivery(reviewID)
		} else {
			// Hold the delivery open until every provider send has finished
			deliveries.Add(1)
			registered = true
			alertDeliveries.Store(reviewID, &deliveries)
			// Mark the review notified only once its delivery can be waited on
			if ReviewNotifiedSet != nil {
				ReviewNotifiedSet(reviewID, events[0].ID)
			}
			defer func() {
				deliveries.Done()
				go func() {
					deliveries.Wait()
					alertDeliveries.CompareAndDelete(reviewID, &deliveries)
				}()
			}()
		}
	}

	// Reset summary idle timer (skip for GenAI updates to avoid re-triggering)
	if !isGenAIUpdate {
		ResetSummaryTimer()
	}

	// Collect snapshot, if available.
	var snapshot io.Reader
	for _, event := range events {
		if event.HasSnapshot {
			snapshot = GetSnapshot(event)
			break
		}
	}

	// Ledger entry under construction: gates accumulate in evaluation
	// order and every exit path records the entry — sent, partial,
	// failed or suppressed — so "why didn't it notify me" always has a
	// recorded answer.
	entry := baseEntry(events[0])
	entry.IsTest = opts.isTest
	switch {
	case opts.isTest:
		entry.Kind = KindTest
	case opts.isTrigger:
		entry.Kind = KindTrigger
	case opts.isReremind:
		entry.Kind = KindReremind
		entry.IsGenAIUpdate = false
		entry.ParentID = latestEntryID(events[0].Extra.ReviewID, KindAlert, KindEscalation, KindGenAIUpdate, KindReremind)
	case opts.isEscalation:
		entry.Kind = KindEscalation
		entry.IsGenAIUpdate = false
		entry.ParentID = latestEntryID(events[0].Extra.ReviewID, KindAlert, KindGenAIUpdate, KindHeld)
	case isGenAIUpdate:
		entry.Kind = KindGenAIUpdate
		entry.ParentID = latestEntryID(events[0].Extra.ReviewID, KindAlert, KindHeld)
	default:
		entry.Kind = KindAlert
	}
	var gates []GateOutcome
	var skipped []Delivery
	addGate := func(gate, outcome, detail string) {
		gates = append(gates, GateOutcome{Gate: gate, Outcome: outcome, Detail: detail})
	}
	suppress := func(reason string, args map[string]string, detail string) {
		entry.Gates = gates
		entry.Deliveries = skipped
		id := recordSuppressedEntry(entry, reason, args, detail)
		completeTestOutcome(opts.testID, id, DecisionSuppressed, reason, skipped)
		if opts.onOutcome != nil {
			opts.onOutcome(DecisionSuppressed)
		}
	}

	// Only alerts with at least one eligible destination can consume a cooldown.
	senders, filtered, channelOff, enabledProfiles := eligibleAlertSenders(events)
	for _, meta := range channelOff {
		skipped = append(skipped, Delivery{Provider: meta.name, Index: meta.index, Status: DeliverySkipped, Error: ReasonChannelSwitchOff})
	}
	skipped = append(skipped, filtered...)
	eligibleCount := len(senders)
	if eligibleCount > 0 {
		addGate("provider_filter", GatePass, gateDetail(
			"eligible "+strings.Join(senderKeyList(senders), ","),
			skippedDetail(filtered)))
	} else {
		addGate("provider_filter", GateDrop, skippedDetail(skipped))
	}

	var routing *RoutingExplain
	routingEmptied := false
	if opts.match != nil {
		var kept []alertSender
		for _, sender := range senders {
			if opts.match(sender) {
				kept = append(kept, sender)
			}
		}
		senders = kept
		addGate("routing", GateSkip, "targeted dispatch")
		routing = &RoutingExplain{Targets: senderKeyList(senders)}
		for _, event := range events {
			if level := threatLevel(event); level > routing.Threat {
				routing.Threat = level
			}
			if hasGenAI(event) {
				routing.ThreatKnown = true
			}
		}
	} else {
		// Routing rules only narrow real alerts; targeted test alerts
		// bypass routing.
		var kept []alertSender
		kept, routing = applyRoutingExplain(senders, events)
		if len(kept) == 0 && len(senders) > 0 {
			routingEmptied = true
		}
		for _, sender := range senders {
			found := false
			for _, k := range kept {
				if k.name == sender.name && k.index == sender.index {
					found = true
					break
				}
			}
			if !found {
				skipped = append(skipped, Delivery{Provider: sender.name, Index: sender.index, Status: DeliverySkipped, Error: ReasonRoutingNoTarget})
			}
		}
		if opts.isTrigger && len(routing.MatchedRules) == 0 {
			// Strict for triggers whatever no_match says (see
			// sendOptions.isTrigger): no rule claimed this trigger, so
			// it sends nowhere and the ledger says why below.
			for _, sender := range kept {
				skipped = append(skipped, Delivery{Provider: sender.name, Index: sender.index, Status: DeliverySkipped, Error: ReasonTriggerNoRule})
			}
			kept = nil
			routing.Targets = nil
			routingEmptied = true
		}
		senders = kept
		detail := routingGateDetail(routing)
		outcome := GatePass
		if routingEmptied {
			outcome = GateDrop
		}
		addGate("routing", outcome, detail)
	}
	entry.Routing = routing

	if len(heldKeys) > 0 {
		heldSet := make(map[heldSenderKey]bool, len(heldKeys))
		for _, k := range heldKeys {
			heldSet[k] = true
		}
		var kept []alertSender
		for _, sender := range senders {
			if heldSet[heldSenderKey{Name: sender.name, Index: sender.index}] {
				skipped = append(skipped, Delivery{Provider: sender.name, Index: sender.index, Status: DeliverySkipped, Error: "held_release"})
			} else {
				kept = append(kept, sender)
			}
		}
		senders = kept
	}
	if opts.heldOnly {
		senders = nil
	}
	if len(senders) == 0 && len(heldKeys) == 0 {
		reason := ReasonNoEligibleProvider
		args := map[string]string{}
		switch {
		case opts.isTrigger && len(routing.MatchedRules) == 0:
			// A trigger no rule claimed is suppressed by design, even
			// under no_match=all: the review alert already covered the
			// event, and only an explicit trigger rule may add another.
			reason = ReasonTriggerNoRule
			args["trigger"] = routing.Trigger
			args["trigger_score"] = fmt.Sprintf("%.3f", routing.TriggerScore)
		case routingEmptied:
			reason = ReasonRoutingNoTarget
			args["matched_rules"] = strings.Join(routing.MatchedRules, ",")
			if routing.NoMatch != "" {
				args["no_match"] = routing.NoMatch
			}
		case eligibleCount == 0 && len(filtered) > 0:
			reason = ReasonProviderFilter
			args["profiles"] = skippedDetail(filtered)
		case eligibleCount == 0 && len(channelOff) > 0 && enabledProfiles > 0:
			reason = ReasonChannelSwitchOff
		}
		log.Info().Str("event_id", events[0].ID).Str("reason_code", reason).Msg("Notification dropped - No eligible provider")
		detail := reason
		if isGenAIUpdate && reason == ReasonProviderFilter && allChannelQuiet(filtered) {
			// Every channel is in its own quiet hours: say the update
			// did not go out and the original message is unchanged,
			// instead of a bare provider_filter code.
			entry.DetailCode = "muted_update"
			entry.DetailArgs = map[string]string{"scope": "channel", "reason_code": reason}
			detail = "这是已发告警的更新，各渠道都在静默时段内，没发出去，原消息保持不变"
		}
		suppress(reason, args, detail)
		return
	}

	// Control switches are the single source of truth for whether an alert
	// may go out at all. This is the ONLY global gate in the send path:
	// every entry point (MQTT events, audio-only reviews, GenAI updates,
	// escalations, summaries) funnels through sendAlert, so a switch that
	// is OFF cannot leak a notification through a side path. Test
	// notifications intentionally bypass the switches.
	if !opts.isTest {
		// First sight of a camera creates its switch (default ON), so the
		// per-camera list in the console always matches real traffic.
		controls.EnsureCameraSwitch(events[0].Camera)
		if !controls.GlobalEnabled() {
			log.Info().Str("event_id", events[0].ID).Str("reason_code", ReasonGlobalSwitchOff).Msg("Notification dropped - Global switch off")
			addGate("switches", GateDrop, ReasonGlobalSwitchOff)
			suppress(ReasonGlobalSwitchOff, nil, "全局通知已关闭")
			return
		}
		if !controls.CameraEnabled(events[0].Camera) {
			log.Info().Str("camera", events[0].Camera).Str("reason_code", ReasonCameraSwitchOff).Msg("Notification dropped - Camera switch off")
			addGate("switches", GateDrop, ReasonCameraSwitchOff)
			suppress(ReasonCameraSwitchOff, nil, "相机通知已关闭")
			return
		}
		if !controls.InstantEnabled() {
			log.Info().Str("event_id", events[0].ID).Str("reason_code", ReasonInstantSwitchOff).Msg("Notification dropped - Instant switch off")
			addGate("switches", GateDrop, ReasonInstantSwitchOff)
			suppress(ReasonInstantSwitchOff, nil, "即时通知已关闭")
			return
		}
		addGate("switches", GatePass, "")
	} else {
		addGate("switches", GateSkip, "test")
	}

	// Timed mutes (per-camera and the all-cameras layer behind the
	// Telegram "全部静默" button): drop the alert without consuming a
	// cooldown or stamping LastNotification, and record the drop in the
	// ledger. Test alerts bypass the mutes. The global timed mute is
	// checked first and never flips the global control switch.
	if !opts.isTest {
		if muted, until := GlobalMuted(); muted {
			log.Info().Time("muted_until", until).Str("reason_code", ReasonMutedGlobal).Msg("Notification dropped - Global timed mute")
			addGate("mute", GateDrop, ReasonMutedGlobal+" until "+until.Format("15:04"))
			suppress(ReasonMutedGlobal, map[string]string{"muted_until": until.Format(time.RFC3339)}, mutedDetail(&entry, isGenAIUpdate, "global", ReasonMutedGlobal, until))
			return
		}
		if muted, until := IsMuted(events[0].Camera); muted {
			log.Info().Str("camera", events[0].Camera).Time("muted_until", until).Str("reason_code", ReasonMutedCamera).Msg("Notification dropped - Camera muted")
			addGate("mute", GateDrop, ReasonMutedCamera+" until "+until.Format("15:04"))
			suppress(ReasonMutedCamera, map[string]string{"muted_until": until.Format(time.RFC3339)}, mutedDetail(&entry, isGenAIUpdate, "camera", ReasonMutedCamera, until))
			return
		}
		addGate("mute", GatePass, "")
	} else {
		addGate("mute", GateSkip, "test")
	}

	// Cross-camera incident grouping (off by default; incident.go).
	// Runs after mute and BEFORE cooldown, so a repeat on a new camera
	// folds into the incident instead of being blind-swallowed by the
	// global cooldown, and folded repeats never consume a cooldown
	// slot. A first ring only opens a PENDING incident here; it is
	// activated after the hourly-cap gate below, or cancelled if any
	// downstream gate swallows it, so a swallowed first ring can never
	// fold the whole walk-through into silence. Bypass list mirrors
	// visit merge, plus a repeat whose threat is already known
	// Critical. When grouping is off no gate is recorded at all, so
	// the ledger chain is byte-identical to the pre-grouping one.
	pendingIncident := ""
	cancelIncident := func() {
		if pendingIncident != "" {
			incidentGroup.cancel(pendingIncident)
			pendingIncident = ""
		}
	}
	if gen := config.ConfigData.Alerts.General; gen.IncidentGroupingOn() {
		switch {
		case opts.isTest || opts.isEscalation || opts.isTrigger || opts.isReremind || isGenAIUpdate:
			addGate("incident_group", GateSkip, "")
		case !slices.Contains(gen.IncidentLabels(), events[0].Label):
			addGate("incident_group", GateSkip, "label")
		case hasGenAI(events[0]) && threatLevel(events[0]) == 2:
			addGate("incident_group", GateSkip, "critical")
		default:
			v := incidentGroup.step(events[0].Camera, events[0].Label, gen, time.Now())
			if v.action == incidentFold {
				log.Info().Str("camera", events[0].Camera).Str("incident_id", v.id).
					Str("reason_code", ReasonIncidentMerged).Msg("Notification folded into cross-camera incident")
				addGate("incident_group", GateDrop, strings.Join(v.cameras, " → "))
				suppress(ReasonIncidentMerged, map[string]string{
					"camera": events[0].Camera, "label": events[0].Label,
					"incident_id": v.id, "merged": fmt.Sprintf("%d", v.merged),
					"cameras": strings.Join(v.cameras, ","),
					"chain":   strings.Join(v.cameras, " → "),
				}, "跨相机重复已合并")
				return
			}
			if v.action == incidentCandidate {
				pendingIncident = v.id
			}
			addGate("incident_group", GatePass, v.id)
		}
	}

	// Reserve once for the entire alert, including all detections in a review.
	// Event, review, and audio-only notifications all pass through this gate.
	// GenAI updates never consume a cooldown: they edit the message the
	// initial alert already sent, so a cooldown must not drop the caption edit.
	// The reservation is releasable: if visit merge folds this alert
	// below, the slot is handed back so a folded same-camera repeat
	// cannot block another camera's genuine first ring.
	var cooldownRes cooldownReservation
	cooldownOK := true
	if !opts.bypassCooldown && !isGenAIUpdate {
		cooldownOK, cooldownRes = notificationCooldown.reserve(events[0].Camera, config.ConfigData.Alerts.General)
	}
	if opts.bypassCooldown || isGenAIUpdate {
		addGate("cooldown", GateSkip, "")
	} else if !cooldownOK {
		log.Info().Str("camera", events[0].Camera).Str("reason_code", ReasonCooldown).Msg("Notification dropped - Cooldown active")
		cooldownSecs := config.ConfigData.Alerts.General.Cooldown
		if cam := config.ConfigData.Alerts.General.CameraCooldown[events[0].Camera]; cam > cooldownSecs {
			cooldownSecs = cam
		}
		addGate("cooldown", GateDrop, fmt.Sprintf("%ds", cooldownSecs))
		cancelIncident()
		suppress(ReasonCooldown, map[string]string{
			"camera":           events[0].Camera,
			"cooldown_seconds": fmt.Sprintf("%d", cooldownSecs),
		}, "冷却中")
		return
	} else {
		addGate("cooldown", GatePass, "")
	}

	// Visit merge (one alert per visit): repeats for the same camera and
	// label inside the level's quiet window fold into the visit; one
	// summary follows once the visit goes quiet (visit.go). Runs after
	// the cooldown gate; a folded repeat hands its cooldown reservation
	// back (see above) instead of occupying the global slot. Never
	// applies to tests, GenAI updates or escalations.
	if opts.isTest || opts.isEscalation || opts.isTrigger || opts.isReremind || isGenAIUpdate {
		addGate("visit_merge", GateSkip, "")
	} else if merged, level, count := visitMerge.check(events[0].Camera, events[0].Label, config.ConfigData.Alerts.General, time.Now()); merged {
		log.Info().Str("camera", events[0].Camera).Str("reason_code", ReasonVisitMerged).Msg("Notification merged into ongoing visit")
		addGate("visit_merge", GateDrop, level)
		notificationCooldown.release(cooldownRes)
		cancelIncident()
		suppress(ReasonVisitMerged, map[string]string{
			"camera": events[0].Camera, "label": events[0].Label,
			"level": level, "merged": fmt.Sprintf("%d", count),
		}, "同一次到访已合并")
		return
	} else {
		addGate("visit_merge", GatePass, level)
	}

	// Hourly cap: a rolling 1-hour window over DISPATCHED alerts, global
	// across providers. Only alerts that reach this gate count — filtered,
	// muted and cooled-down alerts never arrive here. Test alerts are
	// exempt; GenAI updates and escalations count, because the user sees
	// them as alerts.
	if opts.isTest {
		addGate("hourly_cap", GateSkip, "test")
	} else if !hourlyCap.allow(config.ConfigData.Alerts.General.MaxNotificationsPerHour) {
		log.Info().Str("camera", events[0].Camera).Str("reason_code", ReasonHourlyCap).Msg("Notification dropped - Hourly cap reached")
		addGate("hourly_cap", GateDrop, fmt.Sprintf("max %d/h", config.ConfigData.Alerts.General.MaxNotificationsPerHour))
		cancelIncident()
		suppress(ReasonHourlyCap, map[string]string{
			"max_per_hour": fmt.Sprintf("%d", config.ConfigData.Alerts.General.MaxNotificationsPerHour),
		}, "已达每小时上限")
		return
	} else {
		addGate("hourly_cap", GatePass, "")
	}
	// The first ring is through every suppressing gate: activate its
	// incident so later cross-camera repeats may fold into it. The
	// summary will go to exactly this ring's routed targets.
	if pendingIncident != "" {
		incidentGroup.activate(pendingIncident, senderKeyList(senders))
		pendingIncident = ""
	}
	config.Internal.Status.LastNotification = time.Now()

	// send_after_genai split: profiles with the flag hold their
	// notification until the review's GenAI metadata arrives (see
	// genai_wait.go). Eligibility was evaluated above for the whole
	// alert; the hold only defers delivery. No hold when the alert
	// already carries GenAI data, for tests/escalations/updates, or
	// without a review to wait on (events mode, audio-only).
	var heldSenders []alertSender
	if !opts.isTest && !opts.isEscalation && !opts.isReremind && !isGenAIUpdate &&
		events[0].Extra.ReviewID != "" && events[0].Extra.GenAITitle == "" &&
		models.DerefBool(config.ConfigData.Alerts.General.GenAI.Enabled, true) {
		var immediate []alertSender
		for _, sender := range senders {
			if sender.sendAfterGenAI {
				heldSenders = append(heldSenders, sender)
				skipped = append(skipped, Delivery{Provider: sender.name, Index: sender.index, Status: DeliverySkipped, Error: "held_for_genai"})
			} else {
				immediate = append(immediate, sender)
			}
		}
		senders = immediate
	}
	if len(heldSenders) > 0 {
		addGate("genai_hold", GatePass, "held "+strings.Join(senderKeyList(heldSenders), ","))
	} else if len(heldKeys) > 0 {
		addGate("genai_hold", GatePass, "releasing held profiles")
	} else {
		addGate("genai_hold", GateSkip, "")
	}
	entry.Gates = gates

	// Set extra event details & get event used for notifications
	event := setExtras(events)
	event.Extra.IsTest = opts.isTest

	// Create copy of snapshot for each alerting method
	var snap []byte
	if snapshot != nil {
		snap, _ = io.ReadAll(snapshot)
	} else {
		event.HasSnapshot = false
	}

	// Deliver first, then record: the entry carries the real per-channel
	// results. The held entry is recorded before the immediate delivery
	// finishes so a crash mid-delivery still shows the hold; its parent
	// is the main entry id, minted here.
	entry.ID = newLedgerID(time.Now())
	var heldEntryID string
	if len(heldSenders) > 0 {
		held := heldEntry(events[0], senderNames(heldSenders), "held")
		held.Gates = gates
		held.Routing = routing
		if len(senders) > 0 {
			held.ParentID = entry.ID
		}
		heldEntryID = prependHistory(held)
		registerHeld(events, heldSenders, heldEntryID)
	}

	// Delivery + recording run in the background, as provider sends
	// always have: sendAlert must not block the MQTT handler on a slow
	// channel. The entry is still written only after every delivery
	// finished, with real per-channel results; the review's delivery
	// WaitGroup covers the whole tail so a GenAI update waits for the
	// recorded entry too. Held release and escalation run after the
	// recording, preserving their ordering against the main entry.
	finish := func() {
		if len(senders) > 0 {
			results := deliverAndQueue(senders, event, snap, queueContext{
				kind:          queueKindAlert,
				eligible:      !opts.isTest && !isGenAIUpdate && !opts.isEscalation && !opts.isTrigger && !opts.isReremind && !opts.heldOnly,
				allowFallback: !opts.isTest && !isGenAIUpdate,
				parentID:      entry.ID,
			})
			all := append(results, skipped...)
			entry.Gates = append(append([]GateOutcome{}, gates...),
				GateOutcome{Gate: "delivery", Outcome: deliveryGateOutcome(results), Detail: deliveryDetail(results)})
			entry.DetailArgs = map[string]string{"providers": strings.Join(senderNames(senders), ", ")}
			if opts.isReremind {
				entry.Detail = fmt.Sprintf("%s · 高威胁再提醒 %d/%d", strings.Join(senderNames(senders), ", "), opts.reremindN, opts.reremindMax)
				entry.DetailCode = "threat_reremind"
				entry.DetailArgs["n"] = fmt.Sprintf("%d", opts.reremindN)
				entry.DetailArgs["max"] = fmt.Sprintf("%d", opts.reremindMax)
			} else if opts.isEscalation {
				entry.Detail = strings.Join(senderNames(senders), ", ") + " · GenAI 升级提醒"
				entry.DetailCode = "genai_escalation"
			} else if opts.isTrigger {
				entry.Detail = strings.Join(senderNames(senders), ", ") + " · semantic trigger " + events[0].Extra.TriggerName
				entry.DetailCode = "semantic_trigger"
				entry.DetailArgs["trigger"] = events[0].Extra.TriggerName
			} else if isGenAIUpdate {
				entry.Detail = strings.Join(senderNames(senders), ", ") + " · GenAI update"
				entry.DetailCode = "genai_update"
			} else if opts.isTest {
				entry.Detail = strings.Join(senderNames(senders), ", ") + " · test"
				entry.DetailCode = "test"
			} else {
				entry.DetailCode = "providers"
			}
			id := recordDispatch(entry, all)
			decision := decisionForDeliveries(results)
			completeTestOutcome(opts.testID, id, decision, "", all)
			if opts.onOutcome != nil {
				opts.onOutcome(decision)
			}
			// A delivered Critical alert starts the unacknowledged
			// re-reminder chain (off by default; arm checks inside).
			// Tests, triggers and repeats themselves never arm.
			if (decision == DecisionSent || decision == DecisionPartial) &&
				!opts.isTest && !opts.isTrigger && !opts.isReremind {
				armReremindIfNeeded(events)
			}
		} else if len(heldSenders) == 0 && len(heldKeys) == 0 {
			// Unreachable given the empty-senders return above, kept as a
			// guard so a dispatch can never vanish unrecorded.
			suppress(ReasonNoEligibleProvider, nil, ReasonNoEligibleProvider)
		}

		// Release send_after_genai holds with the GenAI-enriched events:
		// those profiles get this as their single notification. Claimed
		// here, after the gates above passed; a gate drop leaves the hold
		// to its timeout fallback.
		if len(heldKeys) > 0 {
			if h := claimHeld(events[0].Extra.ReviewID); h != nil {
				if IsAcked(events[0].Extra.ReviewID) {
					// Ack wins over the held release.
					recordAckedHeldDrop(h)
				} else {
					dispatchHeld(h, events, "released")
				}
			}
		}

		// A GenAI update can escalate: when its threat level reaches an
		// escalation rule, a FRESH alert goes to that rule's targets in
		// addition to the caption edit dispatched above. The escalation is
		// a separate sendAlert call (own cooldown bypass, own ledger
		// entry), and it runs after the edit so the two never race for
		// the same message.
		if isGenAIUpdate && !opts.skipEscalation && !opts.heldOnly {
			escalateIfNeeded(events)
		}
	}
	if registered {
		deliveries.Add(1)
		go func() {
			defer deliveries.Done()
			finish()
		}()
	} else {
		go finish()
	}
}

// mutedDetail renders a timed-mute drop. A GenAI update swallowed
// by a mute gets its own structured explanation — the update did
// not go out and the original message keeps its old content —
// instead of reading exactly like a swallowed new alert. The
// reason_code is unchanged, so statistics and filters keep working.
func mutedDetail(entry *HistoryEntry, isGenAIUpdate bool, scope, reason string, until time.Time) string {
	if !isGenAIUpdate {
		return "已静默至 " + until.Format("15:04")
	}
	entry.DetailCode = "muted_update"
	entry.DetailArgs = map[string]string{
		"scope": scope, "reason_code": reason,
		"muted_until": until.Format(time.RFC3339),
	}
	return "这是已发告警的更新，静默期间没发出去，原消息保持不变，静默至 " + until.Format("15:04")
}

// allChannelQuiet reports whether every filtered profile was
// dropped by its own quiet hours (and at least one was).
func allChannelQuiet(filtered []Delivery) bool {
	if len(filtered) == 0 {
		return false
	}
	for _, d := range filtered {
		if d.Error != "provider_filter:quiet" {
			return false
		}
	}
	return true
}

// skippedDetail renders skipped deliveries as "provider#index:reason".
func skippedDetail(skipped []Delivery) string {
	var parts []string
	for _, d := range skipped {
		parts = append(parts, fmt.Sprintf("%s#%d:%s", d.Provider, d.Index, d.Error))
	}
	return strings.Join(parts, ",")
}

func deliveryGateOutcome(results []Delivery) string {
	if decisionForDeliveries(results) == DecisionSent {
		return GatePass
	}
	return GateDrop
}

func deliveryDetail(results []Delivery) string {
	var parts []string
	for _, d := range results {
		parts = append(parts, fmt.Sprintf("%s#%d:%s", d.Provider, d.Index, d.Status))
	}
	return strings.Join(parts, ",")
}

// senderNames returns the deduplicated provider names of eligible senders,
// in first-seen order, for the history record.
func senderNames(senders []alertSender) []string {
	var names []string
	seen := make(map[string]bool)
	for _, s := range senders {
		if !seen[s.name] {
			seen[s.name] = true
			names = append(names, s.name)
		}
	}
	return names
}

// alertSender is one eligible provider destination, kept with its name and
// profile index so the Web UI history can list where an alert went and a
// targeted test can select exactly one profile. filters is the profile's
// AlertFilter, carried so eligibleAlertSenders can apply it without
// re-reading the config.
type alertSender struct {
	name    string
	index   int
	filters models.AlertFilter
	// enabled mirrors the profile's enabled flag. The sender list
	// carries disabled profiles too so a standby (fallback) target
	// can be a standby-only profile; normal dispatch filters them
	// out in allAlertSendersDetailed.
	enabled bool
	// fallback is the profile's standby target, if configured.
	fallback *models.FallbackTarget
	// sendAfterGenAI mirrors the profile's send_after_genai flag.
	sendAfterGenAI bool
	send           func(models.Event, []byte) DeliveryResult
}

// allAlertSenders lists every enabled provider profile, without applying any
// filters. Event summaries reuse this list directly: a summary covers all
// cameras, so per-provider filters must not drop it.
func allAlertSenders() []alertSender {
	kept, _, _ := allAlertSendersDetailed()
	return kept
}

// allProfileSenders builds a sender for every configured profile,
// enabled or not. Disabled profiles are standby-only: normal
// dispatch never sees them (allAlertSendersDetailed filters), only
// a fallback reroute may deliver through one.
func allProfileSenders() []alertSender {
	var senders []alertSender
	// Send Alerts
	// Apprise API
	for id, profile := range config.ConfigData.Alerts.AppriseAPI {
		{
			provider := notifMeta{name: "apprise_api", index: id}
			senders = append(senders, alertSender{name: "apprise_api", index: id, enabled: profile.Enabled, fallback: profile.Fallback, filters: profile.Filters, sendAfterGenAI: profile.SendAfterGenAI, send: func(event models.Event, snap []byte) DeliveryResult {
				return SendAppriseAPI(event, bytes.NewReader(snap), provider)
			}})
		}
	}
	// Bark
	for id, profile := range config.ConfigData.Alerts.Bark {
		{
			provider := notifMeta{name: "bark", index: id}
			senders = append(senders, alertSender{name: "bark", index: id, enabled: profile.Enabled, fallback: profile.Fallback, filters: profile.Filters, sendAfterGenAI: profile.SendAfterGenAI, send: func(event models.Event, snap []byte) DeliveryResult {
				return SendBark(event, provider)
			}})
		}
	}
	// Discord
	for id, profile := range config.ConfigData.Alerts.Discord {
		{
			provider := notifMeta{name: "discord", index: id}
			senders = append(senders, alertSender{name: "discord", index: id, enabled: profile.Enabled, fallback: profile.Fallback, filters: profile.Filters, sendAfterGenAI: profile.SendAfterGenAI, send: func(event models.Event, snap []byte) DeliveryResult {
				return SendDiscordMessage(event, bytes.NewReader(snap), provider)
			}})
		}
	}
	// Gotify
	for id, profile := range config.ConfigData.Alerts.Gotify {
		{
			provider := notifMeta{name: "gotify", index: id}
			senders = append(senders, alertSender{name: "gotify", index: id, enabled: profile.Enabled, fallback: profile.Fallback, filters: profile.Filters, sendAfterGenAI: profile.SendAfterGenAI, send: func(event models.Event, snap []byte) DeliveryResult {
				return SendGotifyPush(event, provider)
			}})
		}
	}
	// Matrix
	for id, profile := range config.ConfigData.Alerts.Matrix {
		{
			provider := notifMeta{name: "matrix", index: id}
			senders = append(senders, alertSender{name: "matrix", index: id, enabled: profile.Enabled, fallback: profile.Fallback, filters: profile.Filters, sendAfterGenAI: profile.SendAfterGenAI, send: func(event models.Event, snap []byte) DeliveryResult {
				return SendMatrix(event, bytes.NewReader(snap), provider)
			}})
		}
	}
	// Mattermost
	for id, profile := range config.ConfigData.Alerts.Mattermost {
		{
			provider := notifMeta{name: "mattermost", index: id}
			senders = append(senders, alertSender{name: "mattermost", index: id, enabled: profile.Enabled, fallback: profile.Fallback, filters: profile.Filters, sendAfterGenAI: profile.SendAfterGenAI, send: func(event models.Event, snap []byte) DeliveryResult {
				return SendMattermost(event, provider)
			}})
		}
	}
	// Ntfy
	for id, profile := range config.ConfigData.Alerts.Ntfy {
		{
			provider := notifMeta{name: "ntfy", index: id}
			senders = append(senders, alertSender{name: "ntfy", index: id, enabled: profile.Enabled, fallback: profile.Fallback, filters: profile.Filters, sendAfterGenAI: profile.SendAfterGenAI, send: func(event models.Event, snap []byte) DeliveryResult {
				return SendNtfyPush(event, bytes.NewReader(snap), provider)
			}})
		}
	}
	// Pushover
	for id, profile := range config.ConfigData.Alerts.Pushover {
		{
			provider := notifMeta{name: "pushover", index: id}
			senders = append(senders, alertSender{name: "pushover", index: id, enabled: profile.Enabled, fallback: profile.Fallback, filters: profile.Filters, sendAfterGenAI: profile.SendAfterGenAI, send: func(event models.Event, snap []byte) DeliveryResult {
				return SendPushoverMessage(event, bytes.NewReader(snap), provider)
			}})
		}
	}
	// Signal
	for id, profile := range config.ConfigData.Alerts.Signal {
		{
			provider := notifMeta{name: "signal", index: id}
			senders = append(senders, alertSender{name: "signal", index: id, enabled: profile.Enabled, fallback: profile.Fallback, filters: profile.Filters, sendAfterGenAI: profile.SendAfterGenAI, send: func(event models.Event, snap []byte) DeliveryResult {
				return SendSignalMessage(event, bytes.NewReader(snap), provider)
			}})
		}
	}
	// SMTP
	for id, profile := range config.ConfigData.Alerts.SMTP {
		{
			provider := notifMeta{name: "smtp", index: id}
			senders = append(senders, alertSender{name: "smtp", index: id, enabled: profile.Enabled, fallback: profile.Fallback, filters: profile.Filters, sendAfterGenAI: profile.SendAfterGenAI, send: func(event models.Event, snap []byte) DeliveryResult {
				return SendSMTP(event, bytes.NewReader(snap), provider)
			}})
		}
	}
	// Telegram
	for id, profile := range config.ConfigData.Alerts.Telegram {
		{
			provider := notifMeta{name: "telegram", index: id}
			senders = append(senders, alertSender{name: "telegram", index: id, enabled: profile.Enabled, fallback: profile.Fallback, filters: profile.Filters, sendAfterGenAI: profile.SendAfterGenAI, send: func(event models.Event, snap []byte) DeliveryResult {
				return SendTelegramMessage(event, bytes.NewReader(snap), provider)
			}})
		}
	}
	// Webhook
	for id, profile := range config.ConfigData.Alerts.Webhook {
		{
			provider := notifMeta{name: "webhook", index: id}
			senders = append(senders, alertSender{name: "webhook", index: id, enabled: profile.Enabled, fallback: profile.Fallback, filters: profile.Filters, sendAfterGenAI: profile.SendAfterGenAI, send: func(event models.Event, snap []byte) DeliveryResult {
				return SendWebhook(event, provider)
			}})
		}
	}
	return senders
}

// allAlertSendersDetailed additionally reports the profiles removed by
// their channel switch and how many profiles are enabled at all, so the
// ledger can tell "no provider configured" from "channel switched off".
func allAlertSendersDetailed() ([]alertSender, []notifMeta, int) {
	senders := allProfileSenders()
	// Channel switches: a custom switch bound to one profile ("telegram#0")
	// removes that profile from the sender list while it is OFF. The gate
	// lives here, not in eligibleAlertSenders, so scheduled summaries (which
	// call allAlertSenders directly) respect it too. Disabled profiles are
	// standby-only: they never receive normal dispatch, only a reroute.
	var kept []alertSender
	var channelOff []notifMeta
	enabledProfiles := 0
	for _, sender := range senders {
		if !sender.enabled {
			continue
		}
		enabledProfiles++
		if controls.ChannelEnabled(sender.name, sender.index) {
			kept = append(kept, sender)
		} else {
			channelOff = append(channelOff, notifMeta{name: sender.name, index: sender.index})
		}
	}
	return kept, channelOff, enabledProfiles
}

// eligibleAlertSenders applies each profile's filters before reserving a
// cooldown, returning the eligible senders plus the profiles each earlier
// gate removed (per-profile filter sub-reasons, channel switches) and the
// enabled-profile count, for the ledger explanation.
func eligibleAlertSenders(events []models.Event) (senders []alertSender, filtered []Delivery, channelOff []notifMeta, enabledProfiles int) {
	all, channelOff, enabledProfiles := allAlertSendersDetailed()
	for _, sender := range all {
		if ok, subReason, _ := checkAlertFilters(events, sender.filters, notifMeta{name: sender.name, index: sender.index}); ok {
			senders = append(senders, sender)
		} else {
			filtered = append(filtered, Delivery{Provider: sender.name, Index: sender.index, Status: DeliverySkipped, Error: "provider_filter:" + subReason})
		}
	}
	return senders, filtered, channelOff, enabledProfiles
}

// awaitAlertDelivery waits until no alert for reviewID is being delivered,
// including alerts for the review that start while it waits
func awaitAlertDelivery(reviewID string) {
	var waited any
	for {
		pending, ok := alertDeliveries.Load(reviewID)
		if !ok || pending == waited {
			return
		}
		log.Debug().
			Str("review_id", reviewID).
			Msg("Waiting for alert delivery before sending GenAI update")
		pending.(*sync.WaitGroup).Wait()
		waited = pending
	}
}

func buildSnapshotURL(event models.Event) *url.URL {
	var snapurl *url.URL
	if config.ConfigData.Alerts.General.SnapHiRes {
		evtTime := fmt.Sprintf("%v", event.StartTime)
		snapurl, _ = url.Parse(config.ConfigData.Frigate.Server + "/api/" + event.Camera + "/recordings/" + evtTime + "/snapshot.jpg")
	} else {
		// Add optional snapshot modifiers
		snapurl, _ = url.Parse(config.ConfigData.Frigate.Server + "/api/events/" + event.ID + "/snapshot.jpg")
		q := snapurl.Query()
		if config.ConfigData.Alerts.General.SnapBbox {
			q.Add("bbox", "1")
		}
		if config.ConfigData.Alerts.General.SnapTimestamp {
			q.Add("timestamp", "1")
		}
		if config.ConfigData.Alerts.General.SnapCrop {
			q.Add("crop", "1")
		}
		snapurl.RawQuery = q.Encode()
	}
	return snapurl
}

// GetSnapshot downloads a snapshot from Frigate
func GetSnapshot(event models.Event) io.Reader {
	snapurl := buildSnapshotURL(event)

	var response []byte

	attempts := 0
	max_attempts := config.ConfigData.Alerts.General.MaxSnapRetry
	for attempts < max_attempts {
		var err error
		response, err = util.HTTPGet(snapurl.String(), config.ConfigData.Frigate.Insecure, "", config.ConfigData.Frigate.Headers...)
		if err != nil {
			attempts += 1
			if err.Error() == "404" {
				time.Sleep(2 * time.Second)
				log.Info().
					Str("event_id", event.ID).
					Int("attempt", attempts).
					Int("max_attempts", max_attempts).
					Msgf("Waiting for snapshot to be available")
				continue
			} else {
				log.Warn().
					Str("event_id", event.ID).
					Err(err).
					Msgf("Could not access snapshot")
				return nil
			}
		} else {
			break
		}
	}
	if attempts == max_attempts {
		return nil
	}
	return bytes.NewReader(response)
}

// GetClip downloads a event video clip from Frigate
func GetClip(event models.Event) io.Reader {
	clipurl := config.ConfigData.Frigate.Server + "/api/events/" + event.ID + "/clip.mp4"
	var response []byte

	attempts := 0
	max_attempts := config.ConfigData.Alerts.General.MaxSnapRetry
	for attempts < max_attempts {
		var err error
		response, err = util.HTTPGet(clipurl, config.ConfigData.Frigate.Insecure, "", config.ConfigData.Frigate.Headers...)
		if err != nil {
			attempts += 1
			if err.Error() == "404" {
				time.Sleep(2 * time.Second)
				log.Info().
					Str("event_id", event.ID).
					Int("attempt", attempts).
					Int("max_attempts", max_attempts).
					Msgf("Waiting for clip to be available")
				continue
			} else {
				log.Warn().
					Str("event_id", event.ID).
					Err(err).
					Msgf("Could not access clip")
				return nil
			}
		} else if len(response) == 0 {
			// Frigate is probably still processing the clip
			// Wait a bit and try again
			attempts += 1
			time.Sleep(2 * time.Second)
			log.Info().
				Str("event_id", event.ID).
				Int("attempt", attempts).
				Int("max_attempts", max_attempts).
				Msgf("Waiting for clip to be available")
		} else {
			log.Debug().
				Str("event_id", event.ID).
				Msgf("Clip available")
			break
		}
	}
	if attempts == max_attempts {
		return nil
	}
	return bytes.NewReader(response)
}

// setExtras adds additional data into the event model to be used for templates
func setExtras(events []models.Event) models.Event {
	// Pull first event, which will be used to store info relevant to notifications
	key := events[0]

	// Set Event link
	key.Extra.EventLink = config.ConfigData.Frigate.PublicURL + "/api/events/" + key.ID + "/clip.mp4"

	// Add Frigate Major version metadata
	key.Extra.FrigateMajorVersion = config.Internal.FrigateVersion

	// Transform camera names, example: "test_camera" to "Test Camera"
	caser := cases.Title(language.Und)
	key.Extra.CameraName = caser.String(strings.ReplaceAll(key.Camera, "_", " "))

	// Assign Frigate URL to extra event fields
	key.Extra.LocalURL = config.ConfigData.Frigate.Server
	key.Extra.PublicURL = config.ConfigData.Frigate.PublicURL

	// Create list of all detected objects / license plates (mostly applicable to /reviews)
	var labelList []string
	var sublabelList []string
	var licenseplateList []string
	for _, event := range events {
		if !slices.Contains(labelList, event.Label) {
			labelList = append(labelList, event.Label)
		}
		if !slices.Contains(sublabelList, event.SubLabel) {
			sublabelList = append(sublabelList, event.SubLabel)
		}
		if !slices.Contains(licenseplateList, event.Data.RecognizedLicensePlate) {
			licenseplateList = append(licenseplateList, event.Data.RecognizedLicensePlate)
		}
	}
	key.Extra.LabelList = strings.Join(labelList, ", ")
	key.Extra.SubLabelList = strings.Join(sublabelList, ", ")
	key.Extra.LicensePlateList = strings.Join(licenseplateList, ", ")

	// MQTT uses CurrentZones, Web API uses Zones
	// Combine into one object to use regardless of connection method
	for _, event := range events {
		key.Zones = append(key.Zones, event.CurrentZones...)
	}
	// Remove duplicates
	slices.Sort(key.Zones)
	key.Zones = slices.Compact(key.Zones)
	// Join zones into plain comma-separated string
	key.Extra.ZoneList = strings.Join(key.Zones, ", ")

	// If certain time format is provided, re-format date / time string
	eventTime := time.Unix(int64(key.StartTime), 0)
	key.Extra.UnixStartTime = eventTime.Unix()
	key.Extra.FormattedTime = eventTime.String()
	if config.ConfigData.Alerts.General.TimeFormat != "" {
		key.Extra.FormattedTime = eventTime.Format(config.ConfigData.Alerts.General.TimeFormat)
	}

	// Calc TopScore percentage
	key.Extra.TopScorePercent = fmt.Sprintf("%v%%", int((key.TopScore * 100)))

	// Calc License Plate score percentage
	key.Extra.LicensePlatePercent = fmt.Sprintf("%v%%", int((key.Data.RecognizedLicensePlateScore * 100)))

	// GenAI object description
	key.Extra.Description = key.Data.Description

	return key
}

// fallbackMessageText is delivered when a template cannot be rendered at
// send time. A broken template must never kill the process (round 4 W1:
// Execute failure used to be log.Fatal, template.Must panicked on a bad
// file template, and a failed custom Parse left tmpl nil). The fallback
// still tells the user what happened and where; the render error is
// logged at Error level and the delivery itself lands in the ledger via
// the normal sender path.
func fallbackMessageText(event models.Event) string {
	return fmt.Sprintf("Frigate alert: %s detected on %s (message template failed to render — check the template in the Web UI)", event.Label, event.Camera)
}

// Build notification based on template
func renderMessage(sourceTemplate string, event models.Event, mtype string, provider string) string {
	// Render template
	var tmpl *template.Template
	var err error
	if sourceTemplate == "markdown" || sourceTemplate == "plaintext" || sourceTemplate == "html" || sourceTemplate == "json" {
		tmpl, err = template.New(sourceTemplate+".template").Funcs(TemplateFuncs()).ParseFS(TemplateFiles, "templates/"+sourceTemplate+".template")
	} else {
		tmpl, err = template.New("custom").Funcs(TemplateFuncs()).Parse(sourceTemplate)
	}
	if err != nil {
		log.Error().Err(err).Str("event_id", event.ID).Str("provider", provider).
			Msg("Failed to parse event message template; sending fallback text")
		return fallbackMessageText(event)
	}

	var renderedTemplate bytes.Buffer
	if err := tmpl.Execute(&renderedTemplate, event); err != nil {
		log.Error().Err(err).Str("event_id", event.ID).Str("provider", provider).
			Msg("Failed to render event message; sending fallback text")
		return fallbackMessageText(event)
	}

	log.Debug().
		Str("event_id", event.ID).
		Str("provider", provider).
		Str("rendered_template", renderedTemplate.String()).
		Msgf("Rendered %s template", mtype)

	return renderedTemplate.String()

}

// Build HTTP headers or params based on template
func renderHTTPKV(list []map[string]string, event models.Event, kvtype string, provider string) []map[string]string {
	var renderedList []map[string]string

	for _, item := range list {
		for k, v := range item {
			// Render. A bad header/param template degrades to the raw
			// value (round 4 W1: this used to log.Fatal on Execute
			// failure and nil-panic after a failed Parse).
			tmpl, err := template.New("custom").Funcs(TemplateFuncs()).Parse(v)
			if err != nil {
				log.Error().Err(err).Str("event_id", event.ID).Str("provider", provider).
					Msgf("Failed to parse HTTP %s template; sending raw value", kvtype)
			} else {
				var renderedTemplate bytes.Buffer
				if err := tmpl.Execute(&renderedTemplate, event); err != nil {
					log.Error().Err(err).Str("event_id", event.ID).Str("provider", provider).
						Msgf("Failed to render HTTP %s; sending raw value", kvtype)
				} else {
					v = renderedTemplate.String()
				}
			}
			renderedList = append(renderedList, map[string]string{k: v})
		}
	}

	log.Debug().
		Str("event_id", event.ID).
		Str("provider", provider).
		Interface("rendered_template", renderedList).
		Msgf("Rendered HTTP %s template", kvtype)

	return renderedList
}

// includeenv retrieves environment variables for use within templates
func includeenv(env string) string {
	if strings.HasPrefix(env, "FN_") {
		value, ok := os.LookupEnv(env)
		if !ok {
			log.Warn().
				Msgf("Could not find matching env: %v", env)
			return ""
		}
		return value
	} else {
		log.Warn().
			Msg("Env vars used in templates must contain FN_ prefix")
		return ""

	}
}
