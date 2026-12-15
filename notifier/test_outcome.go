package notifier

import (
	"crypto/rand"
	"encoding/hex"
	"sync"
	"time"

	"github.com/izerok/frigate-notify-plus/models"
)

// Test outcome tracking (round 10): a manual test used to be judged by
// polling the cumulative sent/failed counters, so a real alert landing
// during the test could impersonate its success and one channel
// succeeding masked the others failing. Now every test gets an ID and
// the dispatch itself records the per-channel outcome under it; the
// console polls that ID and reports exactly what this test did.

type TestDeliveryOutcome struct {
	Provider string `json:"provider"`
	Index    int    `json:"index"`
	Status   string `json:"status"` // sent | failed | skipped
	Error    string `json:"error,omitempty"`
}

type TestOutcome struct {
	ID         string                `json:"test_id"`
	Done       bool                  `json:"done"`
	Decision   string                `json:"decision,omitempty"` // sent | partial | failed | suppressed
	Reason     string                `json:"reason,omitempty"`
	EntryID    string                `json:"entry_id,omitempty"`
	Deliveries []TestDeliveryOutcome `json:"deliveries,omitempty"`
	StartedAt  time.Time             `json:"started_at"`
}

var testOutcomes = struct {
	mu sync.Mutex
	m  map[string]*TestOutcome
}{m: map[string]*TestOutcome{}}

// RegisterTestOutcome mints a test ID and records it as pending.
func RegisterTestOutcome() string {
	var b [8]byte
	_, _ = rand.Read(b[:])
	id := "test-" + hex.EncodeToString(b[:])
	testOutcomes.mu.Lock()
	defer testOutcomes.mu.Unlock()
	// Prune stale outcomes so the registry cannot grow unbounded.
	cutoff := time.Now().Add(-10 * time.Minute)
	for k, v := range testOutcomes.m {
		if v.StartedAt.Before(cutoff) {
			delete(testOutcomes.m, k)
		}
	}
	testOutcomes.m[id] = &TestOutcome{ID: id, StartedAt: time.Now()}
	return id
}

func completeTestOutcome(id, entryID, decision, reason string, deliveries []Delivery) {
	if id == "" {
		return
	}
	testOutcomes.mu.Lock()
	defer testOutcomes.mu.Unlock()
	o, ok := testOutcomes.m[id]
	if !ok {
		return
	}
	o.Done = true
	o.EntryID = entryID
	o.Decision = decision
	o.Reason = reason
	o.Deliveries = nil
	for _, d := range deliveries {
		o.Deliveries = append(o.Deliveries, TestDeliveryOutcome{
			Provider: d.Provider, Index: d.Index, Status: d.Status, Error: d.Error,
		})
	}
}

// GetTestOutcome returns a copy of the outcome for id.
func GetTestOutcome(id string) (TestOutcome, bool) {
	testOutcomes.mu.Lock()
	defer testOutcomes.mu.Unlock()
	o, ok := testOutcomes.m[id]
	if !ok {
		return TestOutcome{}, false
	}
	out := *o
	out.Deliveries = append([]TestDeliveryOutcome(nil), o.Deliveries...)
	return out, true
}

// SendTestAlertTracked sends a manual test and records its outcome
// under testID. provider "" tests every enabled profile; index nil
// tests every profile of the provider.
func SendTestAlertTracked(events []models.Event, provider string, index *int, testID string) {
	opts := sendOptions{bypassCooldown: true, isTest: true, testID: testID}
	if provider != "" {
		opts.match = func(s alertSender) bool {
			return s.name == provider && (index == nil || s.index == *index)
		}
	}
	sendAlert(events, opts)
}
