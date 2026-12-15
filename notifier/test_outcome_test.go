package notifier

import (
	"testing"
	"time"
)

func TestTestOutcomeRegistry(t *testing.T) {
	id := RegisterTestOutcome()
	o, ok := GetTestOutcome(id)
	if !ok || o.Done {
		t.Fatalf("fresh outcome = %+v ok=%v, want pending", o, ok)
	}
	completeTestOutcome(id, "entry1", DecisionPartial, "", []Delivery{
		{Provider: "bark", Index: 0, Status: DeliverySent},
		{Provider: "telegram", Index: 0, Status: DeliveryFailed, Error: "401"},
	})
	o, ok = GetTestOutcome(id)
	if !ok || !o.Done || o.Decision != DecisionPartial || o.EntryID != "entry1" {
		t.Fatalf("completed outcome wrong: %+v", o)
	}
	if len(o.Deliveries) != 2 || o.Deliveries[1].Error != "401" {
		t.Fatalf("deliveries wrong: %+v", o.Deliveries)
	}
	if _, ok := GetTestOutcome("test-nope"); ok {
		t.Fatal("unknown id must not resolve")
	}
	// Stale outcomes are pruned on the next registration.
	testOutcomes.mu.Lock()
	testOutcomes.m[id].StartedAt = time.Now().Add(-11 * time.Minute)
	testOutcomes.mu.Unlock()
	RegisterTestOutcome()
	if _, ok := GetTestOutcome(id); ok {
		t.Fatal("stale outcome should be pruned")
	}
}
