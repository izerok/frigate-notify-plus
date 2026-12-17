package notifier

import (
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"math/rand/v2"
	"os"
	"path/filepath"
	"sync"
	"time"

	"github.com/rs/zerolog/log"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/controls"
	"github.com/izerok/frigate-notify-plus/models"
	"github.com/izerok/frigate-notify-plus/util"
)

// Redelivery queue (r15 W1, opt-in via
// alerts.general.delivery_retry.enabled, default off).
//
// When a channel fails transiently — network error, timeout, HTTP
// 408/425/429/5xx — the alert is kept here and redelivered with
// exponential backoff until it succeeds or ages out (max_age_hours,
// default 6h), instead of being lost the moment the channel blinks.
// The in-request HTTP retry (util.StatusRetryEnabled) shares the
// same toggle: with it off, nothing in this file runs and delivery
// behaves exactly as before.
//
// Safety rules, in order of how much they matter:
//
//   - Only ordinary alerts and disconnect/recovery system alerts
//     queue. Test alerts, GenAI updates and escalations, summaries,
//     digests, re-reminders and triggers never do — their value is
//     tied to the moment, and a late copy is a duplicate buzz.
//   - SMTP never queues, and neither does emergency-priority
//     Pushover: a lost response there may already have delivered,
//     and a duplicate emergency alert is worse than a missed retry.
//     (Pushover below emergency priority does queue.)
//   - Entries store the event and the sender key only — never the
//     rendered payload, the target URL, headers, or snapshot bytes,
//     all of which can carry credentials. The profile is re-resolved
//     from the live config at redelivery, and the snapshot is
//     re-fetched from Frigate (text-only when it is gone).
//   - Per-profile FIFO, single-flight: one redelivery per profile at
//     a time, in enqueue order, at most deliveryQueueConcurrency
//     profiles at once, so a recovering channel is not stormed and
//     alerts never arrive out of order on one channel.
//   - Gates are re-checked at redelivery (global/camera/instant
//     switches and timed mutes for alerts, global switch for system
//     alerts, channel switch and profile enabled via resolution).
//     A closed gate drops the entry and records why; cooldown and
//     the hourly cap are not re-consumed (the alert counted once).
//   - At-least-once: a crash mid-redelivery leaves the entry queued
//     and it sends again after restart. Webhook payloads carry the
//     stable event id for receiver-side dedupe.
//
// Persistence mirrors the GenAI hold queue: $DATA_DIR/
// delivery_queue.json, whole-file rewrite via tmp+rename, only ever
// created by the first enqueue. Without a data directory the queue
// is memory-only. Entries loaded while the toggle is off are kept
// untouched (not sent, not dropped) until it is turned back on.

const (
	deliveryQueueConcurrency = 2
	deliveryQueueTick        = 5 * time.Second
	// Backoff bounds for redelivery attempts: 30s doubling to 30m.
	deliveryBackoffBase = 30 * time.Second
	deliveryBackoffCap  = 30 * time.Minute
)

// Queue kinds: how the entry is gated at redelivery.
const (
	queueKindAlert  = "alert"
	queueKindSystem = "system"
)

// queuedDelivery is one pending redelivery. Event is the
// post-setExtras event the original dispatch used (thumbnail
// stripped); Sender is re-resolved against the live config.
type queuedDelivery struct {
	ID             string        `json:"id"`
	Kind           string        `json:"kind"`
	Event          models.Event  `json:"event"`
	Sender         heldSenderKey `json:"sender"`
	ParentID       string        `json:"parent_id,omitempty"`
	Label          string        `json:"label,omitempty"`
	AllowFallback  bool          `json:"allow_fallback,omitempty"`
	Attempts       int           `json:"attempts"`
	EnqueuedAt     time.Time     `json:"enqueued_at"`
	NextAt         time.Time     `json:"next_at"`
	ExpiresAt      time.Time     `json:"expires_at"`
	LastCategory   string        `json:"last_category,omitempty"`
	LastHTTPStatus int           `json:"last_http_status,omitempty"`

	inFlight bool `json:"-"`
}

var (
	deliveryQueueMu      sync.Mutex
	deliveryQueue        []*queuedDelivery
	deliveryQueueFile    string
	deliveryQueueWake    = make(chan struct{}, 1)
	deliveryQueueStarted bool
	deliveryQueueWG      sync.WaitGroup // in-flight attempts, for tests

	deliveryNowFn = time.Now
	// deliveryJitterFn spreads redelivery times ±20%.
	deliveryJitterFn = func(d time.Duration) time.Duration {
		if d <= 0 {
			return d
		}
		return d + time.Duration(float64(d)*(rand.Float64()*0.4-0.2))
	}
	// Test seams: sender resolution and snapshot re-fetch.
	deliveryResolveSender = func(name string, index int) (alertSender, bool) {
		for _, s := range allAlertSenders() {
			if s.name == name && s.index == index {
				return s, true
			}
		}
		return alertSender{}, false
	}
	deliverySnapshotFn = func(event models.Event) []byte {
		if !event.HasSnapshot {
			return nil
		}
		snap := GetSnapshot(event)
		if snap == nil {
			return nil
		}
		data, _ := io.ReadAll(snap)
		return data
	}
)

func deliveryRetryConfig() models.DeliveryRetry {
	return config.ConfigData.Alerts.General.DeliveryRetry
}

func deliveryRetryEnabled() bool { return deliveryRetryConfig().DeliveryRetryOn() }

// SetDeliveryQueueFile enables queue persistence and loads any
// entries a previous run left behind. Call once at startup next to
// the other data files. Pass "" for memory-only. Loading never sends
// anything by itself; the worker (StartDeliveryQueue) does, and only
// while the toggle is on.
func SetDeliveryQueueFile(path string) {
	deliveryQueueMu.Lock()
	defer deliveryQueueMu.Unlock()
	deliveryQueueFile = path
	deliveryQueue = nil
	if path == "" {
		publishDeliveryQueueStatusLocked()
		return
	}
	data, err := os.ReadFile(path)
	if err != nil {
		if !os.IsNotExist(err) {
			log.Warn().Err(err).Str("file", path).Msg("Cannot read delivery queue file, pending redeliveries dropped")
		}
		publishDeliveryQueueStatusLocked()
		return
	}
	var stored []*queuedDelivery
	if err := json.Unmarshal(data, &stored); err != nil {
		log.Warn().Err(err).Str("file", path).Msg("Cannot parse delivery queue file, pending redeliveries dropped")
		publishDeliveryQueueStatusLocked()
		return
	}
	for _, e := range stored {
		if e.ID == "" || e.Sender.Name == "" {
			continue
		}
		deliveryQueue = append(deliveryQueue, e)
	}
	if len(deliveryQueue) > 0 {
		log.Info().Int("pending", len(deliveryQueue)).Msg("Loaded pending redeliveries from delivery queue")
	}
	publishDeliveryQueueStatusLocked()
}

// StartDeliveryQueue starts the redelivery worker. It ticks for the
// process lifetime but does nothing while the toggle is off, so
// enabling delivery_retry in the console takes effect without a
// restart (and disabling it pauses redelivery immediately).
func StartDeliveryQueue() {
	deliveryQueueMu.Lock()
	if deliveryQueueStarted {
		deliveryQueueMu.Unlock()
		return
	}
	deliveryQueueStarted = true
	deliveryQueueMu.Unlock()
	go func() {
		ticker := time.NewTicker(deliveryQueueTick)
		for {
			select {
			case <-ticker.C:
			case <-deliveryQueueWake:
			}
			processDueDeliveries(deliveryNowFn())
		}
	}()
}

func wakeDeliveryQueue() {
	select {
	case deliveryQueueWake <- struct{}{}:
	default:
	}
}

// persistDeliveryQueueLocked rewrites the queue file. Callers hold
// deliveryQueueMu. Best-effort, like the hold queue.
func persistDeliveryQueueLocked() {
	if deliveryQueueFile == "" {
		return
	}
	data, err := json.Marshal(deliveryQueue)
	if err != nil {
		log.Warn().Err(err).Msg("Cannot encode delivery queue state")
		return
	}
	tmp := deliveryQueueFile + ".tmp"
	if err := os.MkdirAll(filepath.Dir(deliveryQueueFile), 0o755); err != nil {
		log.Warn().Err(err).Msg("Cannot create delivery queue directory")
		return
	}
	_ = os.Remove(tmp) // a stale tmp must not keep its old mode
	if err := os.WriteFile(tmp, data, 0o600); err != nil {
		log.Warn().Err(err).Msg("Cannot write delivery queue state")
		return
	}
	if err := os.Rename(tmp, deliveryQueueFile); err != nil {
		log.Warn().Err(err).Msg("Cannot replace delivery queue state")
	}
}

func publishDeliveryQueueStatusLocked() {
	st := models.DeliveryQueueStatus{
		Enabled: deliveryRetryEnabled(),
		Pending: len(deliveryQueue),
	}
	if len(deliveryQueue) > 0 {
		st.OldestAt = deliveryQueue[0].EnqueuedAt
		for _, e := range deliveryQueue[1:] {
			if e.EnqueuedAt.Before(st.OldestAt) {
				st.OldestAt = e.EnqueuedAt
			}
		}
	}
	config.Internal.Status.DeliveryQueue = st
}

// deliveryBackoff is the wait before redelivery attempt n (1-based:
// the first redelivery waits backoff(1)), before jitter. A
// server-provided Retry-After wins when longer, capped at the
// backoff cap.
func deliveryBackoff(attempt int, retryAfter time.Duration) time.Duration {
	if attempt < 1 {
		attempt = 1
	}
	d := deliveryBackoffBase << (attempt - 1)
	if d > deliveryBackoffCap || d <= 0 {
		d = deliveryBackoffCap
	}
	if retryAfter > d {
		d = retryAfter
	}
	if d > deliveryBackoffCap {
		d = deliveryBackoffCap
	}
	return deliveryJitterFn(d)
}

// queueEligibleSender applies the per-channel exclusions: SMTP and
// emergency-priority Pushover never queue.
func queueEligibleSender(sender alertSender, event models.Event) bool {
	switch sender.name {
	case "smtp":
		return false
	case "pushover":
		profiles := config.ConfigData.Alerts.Pushover
		if sender.index < 0 || sender.index >= len(profiles) {
			return false
		}
		return pushoverPriority(profiles[sender.index], event) < pushoverPriorityEmergency
	}
	return true
}

// queueContext describes one dispatch for enqueue decisions.
type queueContext struct {
	kind          string // queueKindAlert / queueKindSystem
	eligible      bool   // dispatch kind may queue at all
	allowFallback bool
	parentID      string
	label         string
}

// deliverAndQueue delivers (with standby reroute when allowed) and
// queues the transient failures. A primary whose standby reroute
// delivered is not queued — the user already got the alert. The
// returned deliveries carry Queued/NextAttemptAt for the ledger.
func deliverAndQueue(senders []alertSender, event models.Event, snap []byte, qctx queueContext) []Delivery {
	results := deliverWithFallback(senders, event, snap, qctx.allowFallback)
	if !qctx.eligible || !deliveryRetryEnabled() {
		return results
	}
	// Which primaries were rescued by a standby?
	rescued := map[string]bool{}
	for _, d := range results[len(senders):] {
		if d.Status == DeliverySent && d.FallbackFrom != "" {
			rescued[d.FallbackFrom] = true
		}
	}
	for i, sender := range senders {
		d := &results[i]
		if d.Status != DeliveryFailed || !d.Retryable {
			continue
		}
		if rescued[fmt.Sprintf("%s#%d", sender.name, sender.index)] {
			continue
		}
		if !queueEligibleSender(sender, event) {
			continue
		}
		if nextAt, queued := enqueueDelivery(qctx, sender, event, *d); queued {
			d.Queued = true
			d.NextAttemptAt = &nextAt
		}
	}
	return results
}

func deliveryDedupID(qctx queueContext, sender alertSender, event models.Event) string {
	if event.ID != "" {
		return fmt.Sprintf("%s|%s#%d|%s", qctx.kind, sender.name, sender.index, event.ID)
	}
	return fmt.Sprintf("%s|%s#%d|%s|%s|%v", qctx.kind, sender.name, sender.index,
		qctx.label, event.Camera, event.StartTime)
}

// enqueueDelivery adds one failed delivery to the queue. It returns
// the next attempt time and whether the entry is queued. False means
// not queued: either an identical entry is already pending (the
// original stands, returned time is its next attempt) or the queue
// is full with every entry in flight (the incoming entry is dropped
// with a queue_full ledger note).
func enqueueDelivery(qctx queueContext, sender alertSender, event models.Event, failed Delivery) (time.Time, bool) {
	now := deliveryNowFn()
	cfg := deliveryRetryConfig()
	id := deliveryDedupID(qctx, sender, event)

	// Store a copy without the thumbnail (snapshot bytes never enter
	// the queue file) and never as a test.
	stored := event
	stored.Thumbnail = ""
	stored.Extra.IsTest = false

	entry := &queuedDelivery{
		ID:             id,
		Kind:           qctx.kind,
		Event:          stored,
		Sender:         heldSenderKey{Name: sender.name, Index: sender.index},
		ParentID:       qctx.parentID,
		Label:          qctx.label,
		AllowFallback:  qctx.allowFallback,
		EnqueuedAt:     now,
		ExpiresAt:      now.Add(time.Duration(cfg.DeliveryRetryMaxAgeHours()) * time.Hour),
		LastCategory:   failed.ErrorCategory,
		LastHTTPStatus: failed.HTTPStatus,
	}
	entry.NextAt = now.Add(deliveryBackoff(1, time.Duration(failed.RetryAfterSeconds)*time.Second))

	deliveryQueueMu.Lock()
	for _, e := range deliveryQueue {
		if e.ID == id {
			nextAt := e.NextAt
			deliveryQueueMu.Unlock()
			log.Debug().Str("queue_id", id).Msg("Redelivery already queued, keeping the original")
			return nextAt, true
		}
	}
	// Size cap: evict the oldest non-in-flight entries. The evicted
	// alert is recorded as dropped so it never vanishes silently.
	var evicted []*queuedDelivery
	maxEntries := cfg.DeliveryRetryMaxEntries()
	for len(deliveryQueue) >= maxEntries {
		idx := -1
		for i, e := range deliveryQueue {
			if !e.inFlight {
				idx = i
				break
			}
		}
		if idx < 0 {
			// Every queued entry is mid-redelivery: evicting one would
			// lose its outcome, and appending anyway would break the
			// size cap. Drop the incoming entry instead, with the same
			// ledger note an evicted entry gets.
			deliveryQueueMu.Unlock()
			for _, e := range evicted {
				recordRedeliveryOutcome(e, "dropped", "queue_full", nil)
			}
			recordRedeliveryOutcome(entry, "dropped", "queue_full", nil)
			log.Warn().
				Str("provider", sender.name).Int("provider_id", sender.index).
				Str("event_id", event.ID).
				Msg("Redelivery queue full with all entries in flight, dropping incoming")
			return time.Time{}, false
		}
		evicted = append(evicted, deliveryQueue[idx])
		deliveryQueue = append(deliveryQueue[:idx], deliveryQueue[idx+1:]...)
	}
	deliveryQueue = append(deliveryQueue, entry)
	persistDeliveryQueueLocked()
	publishDeliveryQueueStatusLocked()
	deliveryQueueMu.Unlock()

	for _, e := range evicted {
		recordRedeliveryOutcome(e, "dropped", "queue_full", nil)
	}
	log.Info().
		Str("provider", sender.name).Int("provider_id", sender.index).
		Str("event_id", event.ID).Str("category", failed.ErrorCategory).
		Time("next_attempt", entry.NextAt).
		Msg("Delivery failed transiently, queued for redelivery")
	wakeDeliveryQueue()
	return entry.NextAt, true
}

// processDueDeliveries expires aged-out entries and launches due
// redeliveries: per-profile FIFO single-flight, bounded concurrency.
func processDueDeliveries(now time.Time) {
	if !deliveryRetryEnabled() {
		return
	}
	deliveryQueueMu.Lock()
	var expired []*queuedDelivery
	kept := deliveryQueue[:0]
	for _, e := range deliveryQueue {
		if !e.inFlight && !now.Before(e.ExpiresAt) {
			expired = append(expired, e)
			continue
		}
		kept = append(kept, e)
	}
	deliveryQueue = kept

	inFlight := 0
	senderBusy := map[heldSenderKey]bool{}
	for _, e := range deliveryQueue {
		if e.inFlight {
			inFlight++
			senderBusy[e.Sender] = true
		}
	}
	// Only the head entry per profile may run: later entries for the
	// same profile wait even when the head is not due yet (FIFO).
	headSeen := map[heldSenderKey]bool{}
	var launch []*queuedDelivery
	for _, e := range deliveryQueue {
		if headSeen[e.Sender] {
			continue
		}
		headSeen[e.Sender] = true
		if e.inFlight || senderBusy[e.Sender] || now.Before(e.NextAt) {
			continue
		}
		if inFlight+len(launch) >= deliveryQueueConcurrency {
			continue
		}
		e.inFlight = true
		launch = append(launch, e)
	}
	if len(expired) > 0 {
		persistDeliveryQueueLocked()
	}
	publishDeliveryQueueStatusLocked()
	deliveryQueueMu.Unlock()

	for _, e := range expired {
		recordRedeliveryOutcome(e, "expired", "ttl_expired", nil)
	}
	for _, e := range launch {
		deliveryQueueWG.Add(1)
		go func(e *queuedDelivery) {
			defer deliveryQueueWG.Done()
			attemptRedelivery(e)
		}(e)
	}
}

// attemptRedelivery runs one queued redelivery and folds the outcome
// back into the queue: success removes it, a transient failure
// reschedules with backoff, anything else drops it with a record.
func attemptRedelivery(entry *queuedDelivery) {
	now := deliveryNowFn()
	event := entry.Event

	drop := func(reason string) {
		deliveryQueueMu.Lock()
		removeQueuedLocked(entry.ID)
		persistDeliveryQueueLocked()
		publishDeliveryQueueStatusLocked()
		deliveryQueueMu.Unlock()
		recordRedeliveryOutcome(entry, "dropped", reason, nil)
	}

	sender, ok := deliveryResolveSender(entry.Sender.Name, entry.Sender.Index)
	if !ok {
		// Profile deleted, disabled, or its channel switch is off.
		log.Info().Str("provider", entry.Sender.Name).Int("provider_id", entry.Sender.Index).
			Msg("Queued redelivery dropped - profile no longer resolves")
		drop(ReasonChannelSwitchOff)
		return
	}
	if reason := redeliveryGateDrop(entry, event); reason != "" {
		log.Info().Str("provider", entry.Sender.Name).Str("reason_code", reason).
			Msg("Queued redelivery dropped - gate closed at redelivery")
		drop(reason)
		return
	}

	// Snapshot is re-fetched; when Frigate no longer has it the
	// alert goes text-only rather than not at all.
	snap := deliverySnapshotFn(event)
	if snap == nil {
		event.HasSnapshot = false
	}
	results := deliverWithFallback([]alertSender{sender}, event, snap, entry.AllowFallback)
	primary := results[0]
	delivered := false
	for _, d := range results {
		if d.Status == DeliverySent {
			delivered = true
		}
	}

	deliveryQueueMu.Lock()
	entry.Attempts++
	entry.inFlight = false
	entry.LastCategory = primary.ErrorCategory
	entry.LastHTTPStatus = primary.HTTPStatus
	switch {
	case delivered:
		removeQueuedLocked(entry.ID)
		persistDeliveryQueueLocked()
		publishDeliveryQueueStatusLocked()
		deliveryQueueMu.Unlock()
		recordRedeliveryOutcome(entry, "sent", "", results)
	case primary.Retryable && queueEligibleSender(sender, event) && now.Before(entry.ExpiresAt):
		entry.NextAt = now.Add(deliveryBackoff(entry.Attempts+1,
			time.Duration(primary.RetryAfterSeconds)*time.Second))
		persistDeliveryQueueLocked()
		publishDeliveryQueueStatusLocked()
		nextAt := entry.NextAt
		deliveryQueueMu.Unlock()
		log.Info().Str("provider", entry.Sender.Name).Int("attempts", entry.Attempts).
			Time("next_attempt", nextAt).Msg("Redelivery failed transiently, rescheduled")
	default:
		removeQueuedLocked(entry.ID)
		persistDeliveryQueueLocked()
		publishDeliveryQueueStatusLocked()
		deliveryQueueMu.Unlock()
		recordRedeliveryOutcome(entry, "dropped", ReasonProviderFailed, results)
	}
	wakeDeliveryQueue()
}

// redeliveryGateDrop re-checks the switches/mutes that gated the
// original dispatch. System alerts respect the global switch only,
// mirroring dispatchDisconnectAlert.
func redeliveryGateDrop(entry *queuedDelivery, event models.Event) string {
	if !controls.GlobalEnabled() {
		return ReasonGlobalSwitchOff
	}
	if entry.Kind == queueKindSystem {
		return ""
	}
	if !controls.CameraEnabled(event.Camera) {
		return ReasonCameraSwitchOff
	}
	if !controls.InstantEnabled() {
		return ReasonInstantSwitchOff
	}
	if muted, _ := GlobalMuted(); muted {
		return ReasonMutedGlobal
	}
	if muted, _ := IsMuted(event.Camera); muted {
		return ReasonMutedCamera
	}
	return ""
}

func removeQueuedLocked(id string) {
	for i, e := range deliveryQueue {
		if e.ID == id {
			deliveryQueue = append(deliveryQueue[:i], deliveryQueue[i+1:]...)
			return
		}
	}
}

// recordRedeliveryOutcome writes the ledger entry for a finished
// queue entry: redelivered, expired, or dropped. Intermediate
// retry failures are not recorded (the queue status API shows the
// attempt count); the original dispatch entry already carries the
// first failure and its queued flag.
func recordRedeliveryOutcome(entry *queuedDelivery, outcome, reason string, results []Delivery) {
	ev := entry.Event
	he := baseEntry(ev)
	if he.Camera == "" {
		he.Camera = "全部相机"
	}
	he.Kind = KindRedelivery
	he.ParentID = entry.ParentID
	he.Providers = []string{entry.Sender.Name}
	args := map[string]string{
		"provider": entry.Sender.Name,
		"index":    fmt.Sprintf("%d", entry.Sender.Index),
		"attempts": fmt.Sprintf("%d", entry.Attempts),
		"outcome":  outcome,
	}
	if entry.LastCategory != "" {
		args["category"] = entry.LastCategory
	}
	if reason != "" {
		args["reason_code"] = reason
	}
	he.DetailArgs = args
	switch outcome {
	case "sent":
		he.Decision = DecisionSent
		he.OK = true
		he.Detail = fmt.Sprintf("%s · 补推成功（第 %d 次补推）", entry.Sender.Name, entry.Attempts)
		he.DetailCode = "delivery_redelivered"
	case "expired":
		he.Decision = DecisionFailed
		he.ReasonCode = reason
		he.Detail = fmt.Sprintf("%s · 补推已过期未发送", entry.Sender.Name)
		he.DetailCode = "delivery_expired"
	default:
		he.Decision = DecisionFailed
		he.ReasonCode = reason
		he.Detail = fmt.Sprintf("%s · 补推已放弃（%s）", entry.Sender.Name, reason)
		he.DetailCode = "delivery_dropped"
	}
	he.Result = resultForDecision(he.Decision, he.ReasonCode)
	if len(results) > 0 {
		deliveries := make([]Delivery, len(results))
		copy(deliveries, results)
		for i := range deliveries {
			deliveries[i].Attempts = entry.Attempts
			deliveries[i].Queued = false
			deliveries[i].NextAttemptAt = nil
		}
		he.Deliveries = deliveries
	} else {
		he.Deliveries = []Delivery{{
			Provider:      entry.Sender.Name,
			Index:         entry.Sender.Index,
			Status:        DeliveryFailed,
			Error:         util.ErrorClass{Category: entry.LastCategory, HTTPStatus: entry.LastHTTPStatus}.Code(),
			ErrorCategory: entry.LastCategory,
			HTTPStatus:    entry.LastHTTPStatus,
			Attempts:      entry.Attempts,
		}}
	}
	he.Gates = []GateOutcome{{Gate: "delivery_retry", Outcome: gateOutcomeForRedelivery(outcome), Detail: outcome}}
	prependHistory(he)
}

func gateOutcomeForRedelivery(outcome string) string {
	if outcome == "sent" {
		return GatePass
	}
	return GateDrop
}

// DeliveryQueueSnapshot is the API view of the queue: counts and
// per-entry timing/category, never payloads or URLs.
type DeliveryQueueSnapshot struct {
	Enabled bool                 `json:"enabled"`
	Pending int                  `json:"pending"`
	Entries []DeliveryQueueEntry `json:"entries"`
}

type DeliveryQueueEntry struct {
	ID             string    `json:"id"`
	Provider       string    `json:"provider"`
	Index          int       `json:"index"`
	Kind           string    `json:"kind"`
	Camera         string    `json:"camera,omitempty"`
	EventID        string    `json:"event_id,omitempty"`
	Label          string    `json:"label,omitempty"`
	Attempts       int       `json:"attempts"`
	EnqueuedAt     time.Time `json:"enqueued_at"`
	NextAttemptAt  time.Time `json:"next_attempt_at"`
	ExpiresAt      time.Time `json:"expires_at"`
	LastCategory   string    `json:"last_category,omitempty"`
	LastHTTPStatus int       `json:"last_http_status,omitempty"`
	InFlight       bool      `json:"in_flight,omitempty"`
}

// GetDeliveryQueueSnapshot returns the current queue for the API.
func GetDeliveryQueueSnapshot() DeliveryQueueSnapshot {
	deliveryQueueMu.Lock()
	defer deliveryQueueMu.Unlock()
	snap := DeliveryQueueSnapshot{
		Enabled: deliveryRetryEnabled(),
		Pending: len(deliveryQueue),
		Entries: []DeliveryQueueEntry{},
	}
	for _, e := range deliveryQueue {
		snap.Entries = append(snap.Entries, DeliveryQueueEntry{
			ID:             e.ID,
			Provider:       e.Sender.Name,
			Index:          e.Sender.Index,
			Kind:           e.Kind,
			Camera:         e.Event.Camera,
			EventID:        e.Event.ID,
			Label:          e.Label,
			Attempts:       e.Attempts,
			EnqueuedAt:     e.EnqueuedAt,
			NextAttemptAt:  e.NextAt,
			ExpiresAt:      e.ExpiresAt,
			LastCategory:   e.LastCategory,
			LastHTTPStatus: e.LastHTTPStatus,
			InFlight:       e.inFlight,
		})
	}
	return snap
}

// Manual queue exits (r16): the automatic backoff can leave a
// recovered channel waiting up to 30 minutes, and a queued false
// alarm would ring the moment the channel recovers. Both actions
// are explicit console clicks; neither bypasses the redelivery
// gates, and cancelling is recorded in the ledger like every
// other queue outcome — never a silent disappearance.
var (
	ErrQueueEntryNotFound = errors.New("no such pending redelivery")
	ErrQueueEntryInFlight = errors.New("redelivery already in flight")
	ErrDeliveryRetryOff   = errors.New("delivery retry is off")
)

// RetryQueuedNow moves one pending entry to due-now and wakes the
// worker. FIFO still applies: an entry behind another for the
// same profile waits for the head, it does not jump the queue.
// Refused while the toggle is off (the queue is paused; turning
// it on resumes everything) and while an attempt is in flight.
func RetryQueuedNow(id string) error {
	if !deliveryRetryEnabled() {
		return ErrDeliveryRetryOff
	}
	deliveryQueueMu.Lock()
	for _, e := range deliveryQueue {
		if e.ID != id {
			continue
		}
		if e.inFlight {
			deliveryQueueMu.Unlock()
			return ErrQueueEntryInFlight
		}
		e.NextAt = deliveryNowFn()
		persistDeliveryQueueLocked()
		publishDeliveryQueueStatusLocked()
		deliveryQueueMu.Unlock()
		log.Info().Str("provider", e.Sender.Name).Int("provider_id", e.Sender.Index).
			Msg("Queued redelivery moved to retry now by hand")
		wakeDeliveryQueue()
		return nil
	}
	deliveryQueueMu.Unlock()
	return ErrQueueEntryNotFound
}

// CancelQueued drops one pending entry at the user's request and
// records the drop in the ledger. Allowed while the toggle is
// off too: clearing a paused queue is exactly when it is needed.
// An in-flight attempt cannot be cancelled (it may already have
// delivered); it finishes and records its real outcome.
func CancelQueued(id string) error {
	deliveryQueueMu.Lock()
	for _, e := range deliveryQueue {
		if e.ID != id {
			continue
		}
		if e.inFlight {
			deliveryQueueMu.Unlock()
			return ErrQueueEntryInFlight
		}
		removeQueuedLocked(id)
		persistDeliveryQueueLocked()
		publishDeliveryQueueStatusLocked()
		deliveryQueueMu.Unlock()
		log.Info().Str("provider", e.Sender.Name).Int("provider_id", e.Sender.Index).
			Msg("Queued redelivery cancelled by hand")
		recordRedeliveryOutcome(e, "dropped", ReasonManualCancelled, nil)
		return nil
	}
	deliveryQueueMu.Unlock()
	return ErrQueueEntryNotFound
}
