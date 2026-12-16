package notifier

import (
	"errors"
	"testing"
	"time"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
)

func setDeliveryRetryForTest(on bool) {
	config.ConfigData.Alerts.General.DeliveryRetry.Enabled = models.BoolPtr(on)
}

// Manual exits (r16): retry-now moves an entry to due-now without
// jumping FIFO; cancel drops it with a ledger record; both refuse
// in-flight entries and unknown ids, and retry-now refuses while
// the toggle is off while cancel still clears a paused queue.
func TestQueueManualRetryNowAndCancel(t *testing.T) {
	clock := queueTestSetup(t, true)
	sender := queueStubSender("webhook", 0, failResult(503))
	enqueueDelivery(eligibleAlert, sender, queueEvent("evm1"),
		Delivery{Provider: "webhook", Status: DeliveryFailed, Retryable: true})
	enqueueDelivery(eligibleAlert, sender, queueEvent("evm2"),
		Delivery{Provider: "webhook", Status: DeliveryFailed, Retryable: true})
	snap := GetDeliveryQueueSnapshot()
	if len(snap.Entries) != 2 || snap.Entries[0].ID == "" {
		t.Fatalf("snapshot entries = %+v, want 2 with ids", snap.Entries)
	}
	// Advance past enqueue so NextAt is in the future again.
	*clock = clock.Add(10 * time.Second)
	if err := RetryQueuedNow(snap.Entries[1].ID); err != nil {
		t.Fatalf("RetryQueuedNow: %v", err)
	}
	due := GetDeliveryQueueSnapshot().Entries[1].NextAttemptAt
	if !due.Equal(*clock) {
		t.Errorf("next attempt = %v, want due-now %v", due, *clock)
	}
	if err := RetryQueuedNow("nope"); !errors.Is(err, ErrQueueEntryNotFound) {
		t.Errorf("unknown id err = %v, want ErrQueueEntryNotFound", err)
	}
	// Cancel records the drop in the ledger.
	if err := CancelQueued(snap.Entries[0].ID); err != nil {
		t.Fatalf("CancelQueued: %v", err)
	}
	if queueLen() != 1 {
		t.Fatalf("queue len = %d after cancel, want 1", queueLen())
	}
	found := false
	for _, e := range QueryHistory(HistoryQuery{}).Entries {
		if e.Kind == KindRedelivery && e.ReasonCode == ReasonManualCancelled {
			found = true
		}
	}
	if !found {
		t.Error("cancel must record a manual_cancelled ledger entry")
	}
	// In-flight entries refuse both actions.
	deliveryQueueMu.Lock()
	deliveryQueue[0].inFlight = true
	deliveryQueueMu.Unlock()
	id := GetDeliveryQueueSnapshot().Entries[0].ID
	if !GetDeliveryQueueSnapshot().Entries[0].InFlight {
		t.Error("snapshot must flag in-flight entries")
	}
	if err := RetryQueuedNow(id); !errors.Is(err, ErrQueueEntryInFlight) {
		t.Errorf("in-flight retry err = %v", err)
	}
	if err := CancelQueued(id); !errors.Is(err, ErrQueueEntryInFlight) {
		t.Errorf("in-flight cancel err = %v", err)
	}
	deliveryQueueMu.Lock()
	deliveryQueue[0].inFlight = false
	deliveryQueueMu.Unlock()
}

func TestQueueManualRetryOffCancelStillWorks(t *testing.T) {
	queueTestSetup(t, true)
	sender := queueStubSender("webhook", 0, failResult(503))
	enqueueDelivery(eligibleAlert, sender, queueEvent("evm3"),
		Delivery{Provider: "webhook", Status: DeliveryFailed, Retryable: true})
	id := GetDeliveryQueueSnapshot().Entries[0].ID
	// Toggle off: queue paused. Retry-now refuses, cancel clears.
	setDeliveryRetryForTest(false)
	if err := RetryQueuedNow(id); !errors.Is(err, ErrDeliveryRetryOff) {
		t.Errorf("retry while off err = %v, want ErrDeliveryRetryOff", err)
	}
	if err := CancelQueued(id); err != nil {
		t.Errorf("cancel while off: %v", err)
	}
	if queueLen() != 0 {
		t.Errorf("queue len = %d, want 0", queueLen())
	}
}
