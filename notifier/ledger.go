package notifier

import (
	"crypto/rand"
	"encoding/hex"
	"fmt"
	"sort"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
	"github.com/izerok/frigate-notify-plus/util"
)

// Delivery ledger (v0.3.0 WS-A): every notification decision — sent,
// partially delivered, failed, held, or suppressed at any gate — is
// recorded as one HistoryEntry in the same history.jsonl, with additive
// fields so pre-ledger lines load unchanged. The console history page is
// the ledger view over these entries.

// Entry kinds.
const (
	KindAlert        = "alert"
	KindGenAIUpdate  = "genai_update"
	KindEscalation   = "escalation"
	KindHeld         = "held"
	KindTrigger      = "trigger"
	KindSystem       = "system"
	KindSummary      = "summary"
	KindTest         = "test"
	KindAction       = "action"
	KindSignal       = "signal"
	KindReremind     = "reremind"
	KindSilenceRecap = "silence_recap"
	// KindRedelivery is the outcome entry of a queued redelivery
	// (sent after retry, expired, or dropped): it follows the
	// original dispatch entry via ParentID and is not a new alert.
	KindRedelivery = "redelivery"
)

// Entry decisions.
const (
	DecisionSent       = "sent"
	DecisionPartial    = "partial"
	DecisionFailed     = "failed"
	DecisionSuppressed = "suppressed"
	DecisionHeld       = "held"
)

// Reason codes for suppressed / failed entries. The same strings are the
// log field values and the console filter values.
const (
	ReasonDetectionOnly       = "detection_only"
	ReasonAudioOnly           = "audio_only"
	ReasonCameraExcluded      = "camera_excluded"
	ReasonNoMedia             = "no_media"
	ReasonNotifyOnce          = "notify_once"
	ReasonAlreadyNotifiedZone = "already_notified_zone"
	ReasonNosnap              = "nosnap"
	ReasonQuietGlobal         = "quiet_global"
	ReasonZoneBlocked         = "zone_blocked"
	ReasonZoneUnzoned         = "zone_unzoned"
	ReasonLabelBlocked        = "label_blocked"
	ReasonLabelNotAllowed     = "label_not_allowed"
	ReasonSublabelBlocked     = "sublabel_blocked"
	ReasonMinScore            = "min_score"
	ReasonLicensePlate        = "license_plate"
	ReasonNoEligibleProvider  = "no_eligible_provider"
	ReasonProviderFilter      = "provider_filter"
	ReasonRoutingNoTarget     = "routing_no_target"
	ReasonChannelSwitchOff    = "channel_switch_off"
	ReasonGlobalSwitchOff     = "global_switch_off"
	ReasonCameraSwitchOff     = "camera_switch_off"
	ReasonInstantSwitchOff    = "instant_switch_off"
	ReasonScheduledSwitchOff  = "scheduled_switch_off"
	ReasonMutedGlobal         = "muted_global"
	ReasonMutedCamera         = "muted_camera"
	ReasonCooldown            = "cooldown"
	ReasonVisitMerged         = "visit_merged"
	ReasonIncidentMerged      = "incident_merged"
	ReasonHourlyCap           = "hourly_cap"
	ReasonThreatBelow         = "threat_below"
	ReasonThreatAbove         = "threat_above"
	ReasonTriggerNoRule       = "trigger_no_rule"
	ReasonTriggerDuplicate    = "trigger_duplicate"
	ReasonTriggerEventMissing = "trigger_event_missing"
	ReasonProviderFailed      = "provider_failed"
	ReasonManualCancelled     = "manual_cancelled"
	ReasonAckedSuppressed     = "acked_suppressed"
	ReasonSignalCooldown      = "signal_cooldown"
	ReasonFallbackDuplicate   = "fallback_duplicate"
	ReasonFallbackMissing     = "fallback_missing"
	// ReasonBackfillOverflow marks a review recovered after an MQTT
	// outage that was past the per-run replay cap: not replayed
	// one by one, folded into the overflow summary, and recorded
	// per review so the summary's "see them in the ledger" is true.
	ReasonBackfillOverflow = "backfill_overflow"
)

// GateOutcome is one gate in an entry's decision chain, in evaluation
// order. Outcome is pass, drop or skip; Detail is a short machine-stable
// explanation (profile names, windows, counts) the console renders next
// to the translated gate name.
type GateOutcome struct {
	Gate    string `json:"gate"`
	Outcome string `json:"outcome"`
	Detail  string `json:"detail,omitempty"`
}

const (
	GatePass = "pass"
	GateDrop = "drop"
	GateSkip = "skip"
)

// Delivery is the per-profile outcome of one dispatch. Status is sent,
// failed or skipped (filtered out, routed away, or channel switch off —
// Error then carries the sub-reason).
type Delivery struct {
	Provider string `json:"provider"`
	Index    int    `json:"index"`
	Status   string `json:"status"`
	// Error is, for a failed delivery, only the sanitized error
	// code ("http_503", "network", "timeout", …) — never the raw
	// error text, which can embed a credential-bearing URL. For a
	// skipped delivery it carries the sub-reason code as before.
	Error     string `json:"error,omitempty"`
	LatencyMs int64  `json:"latency_ms,omitempty"`
	// ErrorCategory / HTTPStatus / Retryable are the classified
	// failure (r15): category is network|timeout|http|config|
	// provider|unknown; retryable says a later redelivery could
	// plausibly succeed.
	ErrorCategory string `json:"error_category,omitempty"`
	HTTPStatus    int    `json:"http_status,omitempty"`
	Retryable     bool   `json:"retryable,omitempty"`
	// Queued marks a failed delivery that entered the opt-in
	// redelivery queue; NextAttemptAt is when it will be retried.
	Queued        bool       `json:"queued,omitempty"`
	NextAttemptAt *time.Time `json:"next_attempt_at,omitempty"`
	// Attempts is set on redelivery outcome deliveries: how many
	// redelivery attempts were made (the original dispatch is not
	// counted).
	Attempts int `json:"attempts,omitempty"`
	// RetryAfterSeconds is the server-provided retry delay, kept
	// in-process only for the queue's scheduling.
	RetryAfterSeconds int `json:"-"`
	// FallbackFrom names the failed primary ("provider#index") when
	// this delivery is a standby reroute; FallbackReason carries
	// that primary's (truncated) error, so the ledger explains why
	// the standby channel buzzed.
	FallbackFrom   string `json:"fallback_from,omitempty"`
	FallbackReason string `json:"fallback_reason,omitempty"`
}

const (
	DeliverySent    = "sent"
	DeliveryFailed  = "failed"
	DeliverySkipped = "skipped"
)

// RoutingExplain records how routing saw the event: the threat level and
// whether it was actually known (GenAI data present), which rules
// matched, and the resulting target profiles ("provider#index").
type RoutingExplain struct {
	Threat       int      `json:"threat"`
	ThreatKnown  bool     `json:"threat_known"`
	MatchedRules []string `json:"matched_rules,omitempty"`
	Targets      []string `json:"targets,omitempty"`
	Trigger      string   `json:"trigger,omitempty"`
	TriggerScore float64  `json:"trigger_score,omitempty"`
	// NoMatch is the policy that decided the outcome when no rule
	// matched ("all" sent to every eligible profile, "none" sent
	// nowhere); empty when a rule matched or no rules are configured.
	NoMatch string `json:"no_match,omitempty"`
}

// DeliveryResult is what every provider sender returns: OK, or the
// failure with its classification. Error keeps the (already
// URL-redacted) message for in-process consumers such as the test
// outcome registry; only the sanitized code derived from Class is
// stored in the ledger and the status page.
type DeliveryResult struct {
	OK    bool
	Error string
	Class util.ErrorClass
}

func deliverySuccess() DeliveryResult { return DeliveryResult{OK: true} }

func deliveryFailure(msg string) DeliveryResult {
	if msg == "" {
		msg = "delivery failed"
	}
	return DeliveryResult{OK: false, Error: msg,
		Class: util.ErrorClass{Category: util.ErrCategoryProvider}}
}

// deliveryFailureErr classifies err (see util.ClassifyError plus the
// provider-library shapes in classifyDeliveryError).
func deliveryFailureErr(err error) DeliveryResult {
	if err == nil {
		return deliveryFailure("")
	}
	return DeliveryResult{OK: false, Error: err.Error(), Class: classifyDeliveryError(err)}
}

// deliveryFailureClassified is for provider-level failures with no
// Go error to classify (a Bark response code, a Gotify error body):
// the caller supplies the class, msg stays in-process only.
func deliveryFailureClassified(msg string, class util.ErrorClass) DeliveryResult {
	if msg == "" {
		msg = "delivery failed"
	}
	if class.Category == "" {
		class.Category = util.ErrCategoryProvider
	}
	return DeliveryResult{OK: false, Error: msg, Class: class}
}

var ledgerIDCounter atomic.Uint64

// newLedgerID mints a time-ordered entry id: UTC timestamp to the
// millisecond, a process counter, and a random suffix so ids stay unique
// across restarts within the same millisecond.
func newLedgerID(t time.Time) string {
	var b [3]byte
	_, _ = rand.Read(b[:])
	return fmt.Sprintf("%s-%04d-%s", t.UTC().Format("20060102T150405.000"),
		ledgerIDCounter.Add(1)%10000, hex.EncodeToString(b[:]))
}

// baseEntry fills the fields every ledger entry shares from its lead event.
func baseEntry(event models.Event) HistoryEntry {
	return HistoryEntry{
		Time:          time.Now(),
		EventID:       event.ID,
		ReviewID:      event.Extra.ReviewID,
		Camera:        event.Camera,
		Labels:        labelsOf(event),
		Zones:         eventZones(event),
		GenAITitle:    event.Extra.GenAITitle,
		GenAISummary:  event.Extra.GenAISummary,
		GenAIThreat:   event.Extra.GenAIThreatLevel,
		Description:   event.Extra.Description,
		IsGenAIUpdate: event.Extra.IsGenAIUpdate,
		Backfill:      event.Extra.Backfill,
	}
}

// DecisionOf derives the decision for entries recorded before the ledger
// fields existed.
func DecisionOf(e HistoryEntry) string {
	if e.Decision != "" {
		return e.Decision
	}
	if e.Held {
		return DecisionHeld
	}
	switch ResultOf(e) {
	case ResultSent:
		return DecisionSent
	case ResultMuted, ResultFiltered:
		return DecisionSuppressed
	case ResultPartial:
		return DecisionPartial
	default:
		return DecisionFailed
	}
}

// KindOf derives the kind for pre-ledger entries.
func KindOf(e HistoryEntry) string {
	if e.Kind != "" {
		return e.Kind
	}
	switch {
	case e.Held:
		return KindHeld
	case e.IsTest:
		return KindTest
	case e.IsGenAIUpdate:
		return KindGenAIUpdate
	default:
		return KindAlert
	}
}

// resultForDecision maps a ledger decision back to the legacy result
// category the console filters and stats buckets use.
func resultForDecision(decision, reason string) string {
	switch decision {
	case DecisionSent, DecisionHeld:
		return ResultSent
	case DecisionPartial:
		return ResultPartial
	case DecisionSuppressed:
		switch reason {
		case ReasonMutedGlobal, ReasonMutedCamera, ReasonCooldown:
			return ResultMuted
		default:
			return ResultFiltered
		}
	default:
		return ResultFailed
	}
}

// RecordSuppressed records one event-layer suppression (quiet hours, zone
// or label filters, already-notified, …) from the events package. Repeat
// suppressions of the same review for the same reason coalesce into one
// entry with a count (see prependHistory).
func RecordSuppressed(event models.Event, reason string, args map[string]string, gates []GateOutcome) string {
	entry := baseEntry(event)
	entry.Kind = KindAlert
	entry.Decision = DecisionSuppressed
	entry.ReasonCode = reason
	entry.ReasonArgs = args
	entry.Gates = gates
	entry.OK = false
	entry.Result = resultForDecision(DecisionSuppressed, reason)
	entry.Detail = reason
	entry.DetailCode = "reason"
	entry.DetailArgs = mergeArgs(args, map[string]string{"reason_code": reason})
	return prependHistory(entry)
}

// RecordSuppressedKind is RecordSuppressed for a non-alert kind: the
// semantic-trigger consumer records its duplicate / missing-event
// decisions here so the ledger shows every trigger outcome, not only
// the ones that reached the send funnel.
func RecordSuppressedKind(event models.Event, kind, reason string, args map[string]string, gates []GateOutcome, routing *RoutingExplain) string {
	entry := baseEntry(event)
	entry.Kind = kind
	entry.Decision = DecisionSuppressed
	entry.ReasonCode = reason
	entry.ReasonArgs = args
	entry.Gates = gates
	entry.Routing = routing
	entry.OK = false
	entry.Result = resultForDecision(DecisionSuppressed, reason)
	entry.Detail = reason
	entry.DetailCode = "reason"
	entry.DetailArgs = mergeArgs(args, map[string]string{"reason_code": reason})
	return prependHistory(entry)
}

// latestEntryID returns the id of the newest retained entry for a review
// whose kind is one of kinds (any kind when empty), or "".
func latestEntryID(reviewID string, kinds ...string) string {
	if reviewID == "" {
		return ""
	}
	historyMu.Lock()
	defer historyMu.Unlock()
	for _, e := range historyEntries {
		if e.ReviewID != reviewID || e.ID == "" {
			continue
		}
		if len(kinds) == 0 {
			return e.ID
		}
		for _, k := range kinds {
			if KindOf(e) == k {
				return e.ID
			}
		}
	}
	return ""
}

// recordDeliveryStatus is the single place provider status counters are
// written: senders return a DeliveryResult and the dispatch layer
// records it here, so the status page and the ledger entry can never
// disagree about an outcome.
func recordDeliveryStatus(name string, index int, res DeliveryResult) {
	n := &config.Internal.Status.Notifications
	var list *[]models.NotifierStatus
	switch name {
	case "apprise_api":
		list = &n.AppriseAPI
	case "bark":
		list = &n.Bark
	case "discord":
		list = &n.Discord
	case "gotify":
		list = &n.Gotify
	case "matrix":
		list = &n.Matrix
	case "mattermost":
		list = &n.Mattermost
	case "ntfy":
		list = &n.Ntfy
	case "pushover":
		list = &n.Pushover
	case "signal":
		list = &n.Signal
	case "smtp":
		list = &n.SMTP
	case "telegram":
		list = &n.Telegram
	case "webhook":
		list = &n.Webhook
	default:
		return
	}
	if index < 0 || index >= len(*list) {
		return
	}
	if res.OK {
		(*list)[index].NotifSuccess()
	} else {
		(*list)[index].NotifFailure(res.Class.Code())
	}
}

// deliverToSenders runs every sender concurrently, records each outcome
// into the provider status, and returns the per-profile deliveries in
// sender order. The dispatch waits for all of them: the ledger entry is
// written after delivery, with real results instead of target names.
func deliverToSenders(senders []alertSender, event models.Event, snap []byte) []Delivery {
	deliveries := make([]Delivery, len(senders))
	var wg sync.WaitGroup
	for i, sender := range senders {
		wg.Add(1)
		go func(i int, sender alertSender) {
			defer wg.Done()
			start := time.Now()
			res := sender.send(event, snap)
			recordDeliveryStatus(sender.name, sender.index, res)
			d := Delivery{
				Provider:  sender.name,
				Index:     sender.index,
				LatencyMs: time.Since(start).Milliseconds(),
			}
			if res.OK {
				d.Status = DeliverySent
			} else {
				d.Status = DeliveryFailed
				d.Error = res.Class.Code()
				d.ErrorCategory = res.Class.Category
				d.HTTPStatus = res.Class.HTTPStatus
				d.Retryable = res.Class.Retryable
				d.RetryAfterSeconds = int(res.Class.RetryAfter.Seconds())
			}
			deliveries[i] = d
		}(i, sender)
	}
	wg.Wait()
	return deliveries
}

// decisionForDeliveries folds attempted deliveries into an entry
// decision: all sent, some sent (partial), or none sent (failed).
func decisionForDeliveries(deliveries []Delivery) string {
	sent, failed := 0, 0
	for _, d := range deliveries {
		switch d.Status {
		case DeliverySent:
			sent++
		case DeliveryFailed:
			failed++
		}
	}
	switch {
	case sent > 0 && failed == 0:
		return DecisionSent
	case sent > 0:
		return DecisionPartial
	default:
		return DecisionFailed
	}
}

// LedgerSummary counts retained entries inside a trailing window by
// decision and by suppression/failure reason, for the console chips.
// The by_camera / by_threat / acked / channel_failures fields (v0.4.0
// digest facts) are additive; threat keys are "0"/"1"/"2" for known
// GenAI threat levels and "unknown" when routing never saw one.
type LedgerSummary struct {
	WindowSeconds int64          `json:"window_seconds"`
	Total         int            `json:"total"`
	ByDecision    map[string]int `json:"by_decision"`
	ByReason      map[string]int `json:"by_reason"`
	TopReasons    []ReasonCount  `json:"top_reasons"`
	ByCamera      map[string]int `json:"by_camera"`
	// ByCameraSent counts only sent/partial entries per camera (the
	// disturbance view: which camera actually buzzed the phone).
	ByCameraSent map[string]int `json:"by_camera_sent"`
	// SentByHour is the trailing-24h sent/partial count in 24 hourly
	// buckets (index 23 = the current hour), coalesced repeats counted
	// individually. It sums to by_decision sent+partial over a 24h
	// window, so the overview trend and the disturbance card agree
	// instead of the trend silently capping at the newest 100 entries.
	SentByHour      []int          `json:"sent_by_hour"`
	ByThreat        map[string]int `json:"by_threat"`
	Acked           int            `json:"acked"`
	ChannelFailures int            `json:"channel_failures"`
	Retention       int            `json:"retention"`
}

// ReasonCount is one reason code with its occurrence count (coalesced
// repeats count individually).
type ReasonCount struct {
	Reason string `json:"reason"`
	Count  int    `json:"count"`
}

// SummarizeLedger aggregates the retained ledger over the trailing window.
func SummarizeLedger(window time.Duration) LedgerSummary {
	now := time.Now()
	sum := summarizeLedgerRange(now.Add(-window), now)
	sum.WindowSeconds = int64(window.Seconds())
	return sum
}

// summarizeLedgerRange aggregates retained entries in [from, to].
// Coalesced repeats count individually in the totals; acked and channel
// failures count per entry (an ack or a failed delivery happens once,
// however many repeats folded into the entry).
func summarizeLedgerRange(from, to time.Time) LedgerSummary {
	return summarizeLedgerRangeFiltered(from, to, nil)
}

// summarizeLedgerRangeFiltered is summarizeLedgerRange with an optional
// entry filter (the digest facts exclude summary/test/action entries so
// a digest never counts itself).
func summarizeLedgerRangeFiltered(from, to time.Time, keep func(HistoryEntry) bool) LedgerSummary {
	historyMu.Lock()
	defer historyMu.Unlock()
	sum := LedgerSummary{
		ByDecision:   map[string]int{},
		ByReason:     map[string]int{},
		ByCamera:     map[string]int{},
		ByCameraSent: map[string]int{},
		ByThreat:     map[string]int{},
		SentByHour:   make([]int, 24),
		Retention:    historyRetention,
	}
	for _, e := range historyEntries {
		if e.Time.Before(from) || e.Time.After(to) {
			continue
		}
		if keep != nil && !keep(e) {
			continue
		}
		n := 1 + e.Coalesced
		sum.Total += n
		sum.ByDecision[DecisionOf(e)] += n
		if e.ReasonCode != "" {
			sum.ByReason[e.ReasonCode] += n
		}
		if e.Camera != "" {
			sum.ByCamera[e.Camera] += n
			if d := DecisionOf(e); d == DecisionSent || d == DecisionPartial {
				sum.ByCameraSent[e.Camera] += n
			}
		}
		if d := DecisionOf(e); d == DecisionSent || d == DecisionPartial {
			if age := int(to.Sub(e.Time) / time.Hour); age >= 0 && age < 24 {
				sum.SentByHour[23-age] += n
			}
		}
		if e.Routing != nil && e.Routing.ThreatKnown {
			sum.ByThreat[fmt.Sprintf("%d", e.Routing.Threat)] += n
		} else {
			sum.ByThreat["unknown"] += n
		}
		if e.Acked {
			sum.Acked++
		}
		for _, d := range e.Deliveries {
			if d.Status == DeliveryFailed {
				sum.ChannelFailures++
			}
		}
	}
	for reason, count := range sum.ByReason {
		sum.TopReasons = append(sum.TopReasons, ReasonCount{Reason: reason, Count: count})
	}
	sort.Slice(sum.TopReasons, func(i, j int) bool {
		if sum.TopReasons[i].Count != sum.TopReasons[j].Count {
			return sum.TopReasons[i].Count > sum.TopReasons[j].Count
		}
		return sum.TopReasons[i].Reason < sum.TopReasons[j].Reason
	})
	if sum.TopReasons == nil {
		sum.TopReasons = []ReasonCount{}
	}
	return sum
}

// senderKeyList renders sender profiles as "provider#index" strings.
func senderKeyList(senders []alertSender) []string {
	keys := make([]string, 0, len(senders))
	for _, s := range senders {
		keys = append(keys, fmt.Sprintf("%s#%d", s.name, s.index))
	}
	return keys
}

// gateDetail joins short fragments for a gate outcome detail.
func gateDetail(parts ...string) string {
	var kept []string
	for _, p := range parts {
		if p != "" {
			kept = append(kept, p)
		}
	}
	return strings.Join(kept, "; ")
}
