package notifier

import (
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
	"github.com/izerok/frigate-notify-plus/util"
)

// queueTestSetup resets the queue, config toggle, history and seams
// to a known state with a controllable clock.
func queueTestSetup(t *testing.T, enabled bool) *time.Time {
	t.Helper()
	oldConfig := config.ConfigData
	oldResolve := deliveryResolveSender
	oldNow := deliveryNowFn
	oldJitter := deliveryJitterFn
	oldSnap := deliverySnapshotFn
	now := time.Date(2026, 12, 16, 10, 0, 0, 0, time.UTC)
	clock := &now
	deliveryNowFn = func() time.Time { return *clock }
	deliveryJitterFn = func(d time.Duration) time.Duration { return d }
	deliverySnapshotFn = func(models.Event) []byte { return nil }

	config.ConfigData.Alerts.General.DeliveryRetry = models.DeliveryRetry{
		Enabled: models.BoolPtr(enabled), MaxAgeHours: models.IntPtr(6), MaxEntries: models.IntPtr(100),
	}
	clearGlobalMuteForTest()

	deliveryQueueMu.Lock()
	deliveryQueue = nil
	deliveryQueueFile = ""
	deliveryQueueMu.Unlock()
	ClearHistory()

	t.Cleanup(func() {
		config.ConfigData = oldConfig
		deliveryResolveSender = oldResolve
		deliveryNowFn = oldNow
		deliveryJitterFn = oldJitter
		deliverySnapshotFn = oldSnap
		deliveryQueueMu.Lock()
		deliveryQueue = nil
		deliveryQueueFile = ""
		deliveryQueueMu.Unlock()
		ClearHistory()
		clearGlobalMuteForTest()
	})
	return clock
}

// clearGlobalMuteForTest resets the timed global mute in memory
// only (MuteGlobalUntil would persist a mute.json into the repo).
func clearGlobalMuteForTest() {
	muteMu.Lock()
	globalMute = time.Time{}
	globalMuteReason = ""
	muteMu.Unlock()
}

func failResult(code int) DeliveryResult {
	return deliveryFailureErr(&util.HTTPStatusError{Code: code})
}

func queueStubSender(provider string, index int, result DeliveryResult) alertSender {
	return alertSender{name: provider, index: index, enabled: true,
		send: func(models.Event, []byte) DeliveryResult { return result }}
}

func queueEvent(id string) models.Event {
	return models.Event{
		ID: id, Camera: "front_door", Label: "person",
		StartTime: 1765879200, HasSnapshot: true,
		Thumbnail: "fake-jpeg-bytes",
	}
}

func queueLen() int {
	deliveryQueueMu.Lock()
	defer deliveryQueueMu.Unlock()
	return len(deliveryQueue)
}

var eligibleAlert = queueContext{kind: queueKindAlert, eligible: true, parentID: "parent-1"}

// Default off: a retryable failure queues nothing and leaves the
// delivery exactly as before (failed, classified, not queued).
func TestQueueDefaultOffZeroBehaviour(t *testing.T) {
	queueTestSetup(t, false)
	senders := []alertSender{queueStubSender("webhook", 0, failResult(503))}
	results := deliverAndQueue(senders, queueEvent("ev1"), nil, eligibleAlert)
	if queueLen() != 0 {
		t.Fatal("queue must stay empty with the toggle off")
	}
	d := results[0]
	if d.Status != DeliveryFailed || d.Queued || d.Error != "http_503" ||
		d.ErrorCategory != "http" || d.HTTPStatus != 503 || !d.Retryable {
		t.Errorf("delivery = %+v, want classified failed http_503, not queued", d)
	}
}

func TestQueueEnqueuesRetryableOnly(t *testing.T) {
	clock := queueTestSetup(t, true)
	senders := []alertSender{
		queueStubSender("webhook", 0, failResult(503)),
		queueStubSender("bark", 0, failResult(401)),
		queueStubSender("smtp", 0, failResult(503)),
		queueStubSender("telegram", 0, deliveryFailure("odd failure")),
	}
	results := deliverAndQueue(senders, queueEvent("ev2"), nil, eligibleAlert)
	if queueLen() != 1 {
		t.Fatalf("queued %d entries, want only the retryable webhook", queueLen())
	}
	if !results[0].Queued || results[0].NextAttemptAt == nil {
		t.Errorf("webhook delivery not marked queued: %+v", results[0])
	}
	if results[1].Queued || results[2].Queued || results[3].Queued {
		t.Errorf("permanent/smtp/unknown must not queue: %+v", results)
	}
	deliveryQueueMu.Lock()
	entry := deliveryQueue[0]
	deliveryQueueMu.Unlock()
	if !entry.NextAt.Equal(clock.Add(30 * time.Second)) {
		t.Errorf("first retry at %v, want +30s", entry.NextAt)
	}
	if entry.Event.Thumbnail != "" {
		t.Error("queued event must not carry snapshot/thumbnail bytes")
	}
}

func TestQueueExcludesPushoverEmergency(t *testing.T) {
	queueTestSetup(t, true)
	profile := models.Pushover{}
	profile.Priority = 2
	config.ConfigData.Alerts.Pushover = []models.Pushover{profile}
	senders := []alertSender{queueStubSender("pushover", 0, failResult(503))}
	deliverAndQueue(senders, queueEvent("ev3"), nil, eligibleAlert)
	if queueLen() != 0 {
		t.Fatal("pushover emergency must not queue (receipt flow)")
	}
	config.ConfigData.Alerts.Pushover[0].Priority = 1
	deliverAndQueue(senders, queueEvent("ev4"), nil, eligibleAlert)
	if queueLen() != 1 {
		t.Fatal("pushover below emergency should queue")
	}
}

func TestQueueDedup(t *testing.T) {
	queueTestSetup(t, true)
	senders := []alertSender{queueStubSender("webhook", 0, failResult(503))}
	deliverAndQueue(senders, queueEvent("ev5"), nil, eligibleAlert)
	deliverAndQueue(senders, queueEvent("ev5"), nil, eligibleAlert)
	if queueLen() != 1 {
		t.Fatalf("same event+profile queued %d times, want dedup to 1", queueLen())
	}
}

func TestQueueCapEvictsOldestWithLedgerNote(t *testing.T) {
	queueTestSetup(t, true)
	config.ConfigData.Alerts.General.DeliveryRetry.MaxEntries = models.IntPtr(2)
	senders := []alertSender{queueStubSender("webhook", 0, failResult(503))}
	for _, id := range []string{"a", "b", "c"} {
		deliverAndQueue(senders, queueEvent(id), nil, eligibleAlert)
	}
	if queueLen() != 2 {
		t.Fatalf("queue len %d, want cap 2", queueLen())
	}
	found := false
	for _, e := range History() {
		if e.Kind == KindRedelivery && e.Decision == DecisionFailed &&
			e.DetailArgs["reason_code"] == "queue_full" {
			found = true
		}
	}
	if !found {
		t.Error("eviction must leave a dropped redelivery ledger entry")
	}
}

func TestQueueBackoffAndRetryAfter(t *testing.T) {
	queueTestSetup(t, true) // identity jitter
	if got := deliveryBackoff(1, 0); got != 30*time.Second {
		t.Errorf("backoff(0)=%v want 30s", got)
	}
	if got := deliveryBackoff(2, 0); got != time.Minute {
		t.Errorf("backoff(1)=%v want 1m", got)
	}
	if got := deliveryBackoff(20, 0); got != 30*time.Minute {
		t.Errorf("backoff cap=%v want 30m", got)
	}
	if got := deliveryBackoff(1, 5*time.Minute); got != 5*time.Minute {
		t.Errorf("Retry-After should win: %v", got)
	}
	if got := deliveryBackoff(1, time.Hour); got != 30*time.Minute {
		t.Errorf("Retry-After capped at 30m: %v", got)
	}
}

// Per-profile FIFO single-flight plus the global concurrency cap:
// three profiles due at once run at most two sends concurrently,
// and a profile's second entry waits for its first.
func TestQueueFIFOAndConcurrencyCap(t *testing.T) {
	clock := queueTestSetup(t, true)
	var concurrent, maxConcurrent atomic.Int32
	release := make(chan struct{})
	blocking := func(provider string, index int) alertSender {
		return alertSender{name: provider, index: index, enabled: true,
			send: func(models.Event, []byte) DeliveryResult {
				n := concurrent.Add(1)
				for {
					old := maxConcurrent.Load()
					if n <= old || maxConcurrent.CompareAndSwap(old, n) {
						break
					}
				}
				<-release
				concurrent.Add(-1)
				return DeliveryResult{OK: true}
			}}
	}
	senders := map[string]alertSender{
		"webhook#0": blocking("webhook", 0),
		"bark#0":    blocking("bark", 0),
		"gotify#0":  blocking("gotify", 0),
	}
	deliveryResolveSender = func(provider string, index int) (alertSender, bool) {
		s, ok := senders[provider+"#0"]
		return s, ok
	}
	// Seed three profiles, webhook with two entries.
	for _, seed := range []struct{ provider, id string }{
		{"webhook", "w1"}, {"webhook", "w2"}, {"bark", "b1"}, {"gotify", "g1"},
	} {
		enqueueDelivery(eligibleAlert, queueStubSender(seed.provider, 0, failResult(503)), queueEvent(seed.id), Delivery{Provider: seed.provider, Index: 0, Status: DeliveryFailed, Retryable: true})
	}
	if queueLen() != 4 {
		t.Fatalf("seeded %d entries", queueLen())
	}
	*clock = clock.Add(time.Minute)
	processDueDeliveries(*clock)
	// Give workers a moment to enter send.
	deadline := time.Now().Add(2 * time.Second)
	for concurrent.Load() < 2 && time.Now().Before(deadline) {
		time.Sleep(5 * time.Millisecond)
	}
	if got := concurrent.Load(); got != 2 {
		t.Errorf("concurrent sends = %d, want cap 2", got)
	}
	close(release)
	deliveryQueueWG.Wait()
	if maxConcurrent.Load() > 2 {
		t.Errorf("max concurrent %d exceeds cap", maxConcurrent.Load())
	}
	// First wave delivered; webhook's second entry becomes due next
	// pass (its head cleared) — run until drained.
	for i := 0; i < 5 && queueLen() > 0; i++ {
		processDueDeliveries(*clock)
		deliveryQueueWG.Wait()
	}
	if queueLen() != 0 {
		t.Errorf("queue did not drain: %d left", queueLen())
	}
}

func TestQueueTTLExpiry(t *testing.T) {
	clock := queueTestSetup(t, true)
	deliveryResolveSender = func(string, int) (alertSender, bool) {
		return queueStubSender("webhook", 0, DeliveryResult{OK: true}), true
	}
	enqueueDelivery(eligibleAlert, queueStubSender("webhook", 0, failResult(503)), queueEvent("old"), Delivery{Provider: "webhook", Status: DeliveryFailed, Retryable: true})
	*clock = clock.Add(7 * time.Hour)
	processDueDeliveries(*clock)
	deliveryQueueWG.Wait()
	if queueLen() != 0 {
		t.Fatal("expired entry must leave the queue")
	}
	found := false
	for _, e := range History() {
		if e.Kind == KindRedelivery && e.Decision == DecisionFailed &&
			e.DetailArgs["reason_code"] == "ttl_expired" && e.ParentID == "parent-1" {
			found = true
		}
	}
	if !found {
		t.Error("expiry must leave a dropped ledger entry linked to the parent")
	}
}

func TestQueueRedeliverySuccessAndReschedule(t *testing.T) {
	clock := queueTestSetup(t, true)
	attempts := 0
	deliveryResolveSender = func(string, int) (alertSender, bool) {
		return alertSender{name: "webhook", enabled: true, send: func(models.Event, []byte) DeliveryResult {
			attempts++
			if attempts == 1 {
				return failResult(503)
			}
			return DeliveryResult{OK: true}
		}}, true
	}
	enqueueDelivery(eligibleAlert, queueStubSender("webhook", 0, failResult(503)), queueEvent("ev6"), Delivery{Provider: "webhook", Status: DeliveryFailed, Retryable: true})
	*clock = clock.Add(time.Minute)
	processDueDeliveries(*clock)
	deliveryQueueWG.Wait()
	if queueLen() != 1 {
		t.Fatal("retryable redelivery failure must stay queued")
	}
	deliveryQueueMu.Lock()
	entry := deliveryQueue[0]
	deliveryQueueMu.Unlock()
	if entry.Attempts != 1 || !entry.NextAt.Equal(clock.Add(time.Minute)) {
		t.Errorf("reschedule wrong: attempts=%d next=%v", entry.Attempts, entry.NextAt)
	}
	*clock = clock.Add(2 * time.Minute)
	processDueDeliveries(*clock)
	deliveryQueueWG.Wait()
	if queueLen() != 0 {
		t.Fatal("successful redelivery must leave the queue")
	}
	found := false
	for _, e := range History() {
		if e.Kind == KindRedelivery && e.Decision == DecisionSent && e.ParentID == "parent-1" {
			found = true
		}
	}
	if !found {
		t.Error("redelivery success must be recorded in history")
	}
}

func TestQueueDropsWhenProfileGoneOrMuted(t *testing.T) {
	clock := queueTestSetup(t, true)
	deliveryResolveSender = func(string, int) (alertSender, bool) {
		return alertSender{}, false
	}
	enqueueDelivery(eligibleAlert, queueStubSender("webhook", 0, failResult(503)), queueEvent("ev7"), Delivery{Provider: "webhook", Status: DeliveryFailed, Retryable: true})
	*clock = clock.Add(time.Minute)
	processDueDeliveries(*clock)
	deliveryQueueWG.Wait()
	if queueLen() != 0 {
		t.Fatal("entry for a removed/disabled profile must drop")
	}

	// Muted at redelivery time: dropped, not sent.
	sent := false
	deliveryResolveSender = func(string, int) (alertSender, bool) {
		return alertSender{name: "webhook", enabled: true, send: func(models.Event, []byte) DeliveryResult {
			sent = true
			return DeliveryResult{OK: true}
		}}, true
	}
	enqueueDelivery(eligibleAlert, queueStubSender("webhook", 0, failResult(503)), queueEvent("ev8"), Delivery{Provider: "webhook", Status: DeliveryFailed, Retryable: true})
	muteMu.Lock()
	globalMute = time.Now().Add(time.Hour)
	muteMu.Unlock()
	*clock = clock.Add(time.Minute)
	processDueDeliveries(*clock)
	deliveryQueueWG.Wait()
	if sent || queueLen() != 0 {
		t.Errorf("muted redelivery: sent=%v queue=%d, want dropped unsent", sent, queueLen())
	}
}

func TestQueuePersistenceRoundTripNoSecrets(t *testing.T) {
	queueTestSetup(t, true)
	file := filepath.Join(t.TempDir(), "delivery_queue.json")
	deliveryQueueMu.Lock()
	deliveryQueueFile = file
	deliveryQueueMu.Unlock()
	enqueueDelivery(eligibleAlert, queueStubSender("webhook", 0, failResult(503)), queueEvent("ev9"), Delivery{Provider: "webhook", Status: DeliveryFailed, Retryable: true})
	data, err := os.ReadFile(file)
	if err != nil {
		t.Fatalf("queue file not written: %v", err)
	}
	for _, banned := range []string{"fake-jpeg-bytes", "http://", "https://", "payload"} {
		if strings.Contains(string(data), banned) {
			t.Errorf("queue file contains %q: %s", banned, data)
		}
	}
	// Simulate restart: wipe memory, load from disk.
	deliveryQueueMu.Lock()
	deliveryQueue = nil
	deliveryQueueMu.Unlock()
	SetDeliveryQueueFile(file)
	if queueLen() != 1 {
		t.Fatal("queue did not restore after restart")
	}
	var stored []map[string]any
	if err := json.Unmarshal(data, &stored); err != nil || len(stored) != 1 {
		t.Fatalf("stored form wrong: %v", err)
	}
}

// A standby that rescued the alert means the primary must not queue
// (the user already got it); when both fail only the primary queues.
func TestQueueFallbackInteraction(t *testing.T) {
	queueTestSetup(t, true)
	hits := standbySetup(t)
	// gateSetup reset the config; re-enable the queue.
	config.ConfigData.Alerts.General.DeliveryRetry = models.DeliveryRetry{
		Enabled: models.BoolPtr(true), MaxAgeHours: models.IntPtr(6), MaxEntries: models.IntPtr(100),
	}
	ctx := eligibleAlert
	ctx.allowFallback = true
	primary := queueStubSender("telegram", 0, failResult(503))
	primary.fallback = webhookStandby()
	results := deliverAndQueue([]alertSender{primary}, queueEvent("ev10"), nil, ctx)
	if hits.Load() != 1 {
		t.Fatalf("standby hits=%d, want rescue attempt", hits.Load())
	}
	if queueLen() != 0 {
		t.Fatal("rescued alert must not queue the primary")
	}
	if results[0].Queued {
		t.Error("primary delivery must not be marked queued after rescue")
	}

	// Standby now fails too (503): only the primary queues.
	config.ConfigData.Alerts.Webhook[0].Server = "http://127.0.0.1:1/hook"
	deliverAndQueue([]alertSender{primary}, queueEvent("ev11"), nil, ctx)
	if queueLen() != 1 {
		t.Fatalf("both failed: queued %d, want primary only", queueLen())
	}
	deliveryQueueMu.Lock()
	provider := deliveryQueue[0].Sender.Name
	deliveryQueueMu.Unlock()
	if provider != "telegram" {
		t.Errorf("queued provider %q, want primary telegram", provider)
	}
}
