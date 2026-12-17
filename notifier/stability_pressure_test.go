package notifier

// Global-test D line: long-run / pressure checks (ledger cap, queue
// overflow, event storm, restart recovery). Local verification only.

import (
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
)

func gtHistoryReset(t *testing.T) {
	t.Helper()
	oldRetention := HistoryRetention()
	t.Cleanup(func() {
		SetHistoryFile("")
		ClearHistory()
		SetHistoryRetention(oldRetention)
	})
	ClearHistory()
}

func gtFileLines(t *testing.T, path string) int {
	t.Helper()
	data, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	return strings.Count(string(data), "\n")
}

// 1a. Ledger: 2600 distinct entries against the default 2000 cap.
func TestGTLedgerCap2000(t *testing.T) {
	gtHistoryReset(t)
	SetHistoryRetention(2000)
	dir := t.TempDir()
	file := filepath.Join(dir, "history.jsonl")
	SetHistoryFile(file)
	base := time.Date(2026, 12, 16, 10, 0, 0, 0, time.UTC)
	start := time.Now()
	for i := 0; i < 2600; i++ {
		prependHistory(HistoryEntry{
			Time: base.Add(time.Duration(i) * time.Second), Camera: "front",
			ReviewID: fmt.Sprintf("rev-%d", i), Decision: DecisionSent, OK: true,
		})
	}
	elapsed := time.Since(start)
	h := History()
	if len(h) != 2000 {
		t.Fatalf("in-memory ledger = %d, want 2000", len(h))
	}
	if h[0].ReviewID != "rev-2599" || h[1999].ReviewID != "rev-600" {
		t.Fatalf("kept window = %s..%s, want rev-2599..rev-600", h[0].ReviewID, h[1999].ReviewID)
	}
	lines := gtFileLines(t, file)
	if lines > 2000+historyCompactionSlack {
		t.Fatalf("history file lines = %d, exceeds retention+slack %d", lines, 2000+historyCompactionSlack)
	}
	// Restart: reload from disk must reproduce the same window.
	SetHistoryFile(file)
	h2 := History()
	if len(h2) != 2000 || h2[0].ReviewID != "rev-2599" || h2[1999].ReviewID != "rev-600" {
		t.Fatalf("after reload len=%d head/tail mismatch", len(h2))
	}
	t.Logf("2600 prepends in %v; file lines=%d", elapsed, lines)
}

// 1b. Ledger coalescing storm: 5000 repeats of one suppressed review.
func TestGTLedgerCoalesceStorm(t *testing.T) {
	gtHistoryReset(t)
	SetHistoryRetention(2000)
	dir := t.TempDir()
	file := filepath.Join(dir, "history.jsonl")
	SetHistoryFile(file)
	base := time.Date(2026, 12, 16, 10, 0, 0, 0, time.UTC)
	start := time.Now()
	for i := 0; i < 5000; i++ {
		prependHistory(HistoryEntry{
			Time: base.Add(time.Duration(i) * time.Second), Camera: "front",
			ReviewID: "rev-same", Decision: DecisionSuppressed, ReasonCode: ReasonCooldown,
		})
	}
	elapsed := time.Since(start)
	h := History()
	if len(h) != 1 {
		t.Fatalf("coalesced ledger entries = %d, want 1", len(h))
	}
	if h[0].Coalesced != 4999 {
		t.Fatalf("coalesced count = %d, want 4999", h[0].Coalesced)
	}
	lines := gtFileLines(t, file)
	SetHistoryFile(file)
	h2 := History()
	if len(h2) != 1 || h2[0].Coalesced != 4999 {
		t.Fatalf("after reload entries=%d coalesced=%v", len(h2), h2)
	}
	t.Logf("5000 coalesced prepends in %v; file lines=%d", elapsed, lines)
}

// 1c. Ledger mixed storm: 10000 distinct suppressed reviews.
func TestGTLedgerStorm10000(t *testing.T) {
	gtHistoryReset(t)
	SetHistoryRetention(2000)
	SetHistoryFile("")
	base := time.Date(2026, 12, 16, 10, 0, 0, 0, time.UTC)
	start := time.Now()
	for i := 0; i < 10000; i++ {
		prependHistory(HistoryEntry{
			Time: base.Add(time.Duration(i) * time.Millisecond), Camera: fmt.Sprintf("cam-%d", i%8),
			ReviewID: fmt.Sprintf("rev-%d", i), Decision: DecisionSuppressed, ReasonCode: ReasonHourlyCap,
		})
	}
	elapsed := time.Since(start)
	h := History()
	if len(h) != 2000 || h[0].ReviewID != "rev-9999" || h[1999].ReviewID != "rev-8000" {
		t.Fatalf("storm window wrong len=%d", len(h))
	}
	t.Logf("10000 distinct prepends in %v (%.0f/s)", elapsed, 10000/elapsed.Seconds())
	// Throughput is logged, not asserted: parallel test lines share
	// the sandbox CPU, so an absolute bound would flake.
}

// 2a. Queue overflow at the default cap 100: 150 enqueues.
func TestGTQueueOverflow100(t *testing.T) {
	queueTestSetup(t, true)
	dir := t.TempDir()
	file := filepath.Join(dir, "delivery_queue.json")
	SetDeliveryQueueFile(file)
	t.Cleanup(func() { SetDeliveryQueueFile("") })
	sender := queueStubSender("webhook", 0, failResult(503))
	qctx := queueContext{kind: queueKindAlert, eligible: true}
	for i := 0; i < 150; i++ {
		enqueueDelivery(qctx, sender, queueEvent(fmt.Sprintf("ev-%d", i)),
			Delivery{Provider: "webhook", ErrorCategory: "http_5xx", HTTPStatus: 503})
	}
	deliveryQueueMu.Lock()
	n := len(deliveryQueue)
	first, last := deliveryQueue[0].Event.ID, deliveryQueue[n-1].Event.ID
	deliveryQueueMu.Unlock()
	if n != 100 {
		t.Fatalf("queue len = %d, want 100", n)
	}
	if first != "ev-50" || last != "ev-149" {
		t.Fatalf("kept window %s..%s, want ev-50..ev-149", first, last)
	}
	dropped := 0
	for _, e := range History() {
		if e.ReasonCode == "queue_full" {
			dropped++
		}
	}
	if dropped != 50 {
		t.Fatalf("queue_full ledger notes = %d, want 50", dropped)
	}
	// Restart: persisted queue reloads intact.
	SetDeliveryQueueFile(file)
	deliveryQueueMu.Lock()
	n2 := len(deliveryQueue)
	first2 := deliveryQueue[0].Event.ID
	deliveryQueueMu.Unlock()
	if n2 != 100 || first2 != "ev-50" {
		t.Fatalf("after reload len=%d first=%s", n2, first2)
	}
}

// 2b. Queue overflow when every queued entry is in flight (small cap).
func TestGTQueueOverflowAllInFlight(t *testing.T) {
	queueTestSetup(t, true)
	config.ConfigData.Alerts.General.DeliveryRetry.MaxEntries = models.IntPtr(2)
	sender := queueStubSender("webhook", 0, failResult(503))
	qctx := queueContext{kind: queueKindAlert, eligible: true}
	for i := 0; i < 2; i++ {
		enqueueDelivery(qctx, sender, queueEvent(fmt.Sprintf("ev-%d", i)),
			Delivery{Provider: "webhook", ErrorCategory: "http_5xx", HTTPStatus: 503})
	}
	deliveryQueueMu.Lock()
	for _, e := range deliveryQueue {
		e.inFlight = true
	}
	deliveryQueueMu.Unlock()
	enqueueDelivery(qctx, sender, queueEvent("ev-2"),
		Delivery{Provider: "webhook", ErrorCategory: "http_5xx", HTTPStatus: 503})
	deliveryQueueMu.Lock()
	n := len(deliveryQueue)
	deliveryQueueMu.Unlock()
	t.Logf("all-in-flight overflow: cap=2 queue len=%d", n)
	if n != 2 {
		t.Errorf("queue len=%d, want cap 2 held", n)
	}
	dropped := 0
	for _, e := range History() {
		if e.ReasonCode == "queue_full" {
			dropped++
		}
	}
	if dropped != 1 {
		t.Errorf("queue_full ledger notes=%d, want 1 for the dropped incoming entry", dropped)
	}
}

// 2c. Queue load with a lowered cap: file holds 100, cap now 10.
func TestGTQueueLoadOverCap(t *testing.T) {
	queueTestSetup(t, true)
	dir := t.TempDir()
	file := filepath.Join(dir, "delivery_queue.json")
	SetDeliveryQueueFile(file)
	t.Cleanup(func() { SetDeliveryQueueFile("") })
	sender := queueStubSender("webhook", 0, failResult(503))
	qctx := queueContext{kind: queueKindAlert, eligible: true}
	for i := 0; i < 100; i++ {
		enqueueDelivery(qctx, sender, queueEvent(fmt.Sprintf("ev-%d", i)),
			Delivery{Provider: "webhook", ErrorCategory: "http_5xx", HTTPStatus: 503})
	}
	config.ConfigData.Alerts.General.DeliveryRetry.MaxEntries = models.IntPtr(10)
	SetDeliveryQueueFile(file) // restart with smaller cap
	deliveryQueueMu.Lock()
	n := len(deliveryQueue)
	deliveryQueueMu.Unlock()
	t.Logf("load over cap: file=100 cap=10 loaded=%d", n)
	enqueueDelivery(qctx, sender, queueEvent("ev-new"),
		Delivery{Provider: "webhook", ErrorCategory: "http_5xx", HTTPStatus: 503})
	deliveryQueueMu.Lock()
	n2 := len(deliveryQueue)
	deliveryQueueMu.Unlock()
	if n2 != 10 {
		t.Errorf("after one enqueue past lowered cap len=%d, want 10", n2)
	}
}

// 3a. Visit-merge storm: 1000 repeats, one camera+label.
func TestGTVisitStorm(t *testing.T) {
	var tr visitTracker
	settings := models.General{VisitMerge: "balanced"}
	now := time.Date(2026, 12, 16, 10, 0, 0, 0, time.UTC)
	passed, merged := 0, 0
	for i := 0; i < 1000; i++ {
		m, _, count := tr.check("front", "person", settings, now.Add(time.Duration(i)*time.Second))
		if m {
			merged++
			if count != merged {
				t.Fatalf("merged count %d != running %d", count, merged)
			}
		} else {
			passed++
		}
	}
	if passed != 1 || merged != 999 {
		t.Fatalf("visit storm passed=%d merged=%d, want 1/999", passed, merged)
	}
	done := tr.flushExpiredMode(now.Add(1000*time.Second+6*time.Minute), false)
	if len(done) != 1 || done[0].merged != 999 {
		t.Fatalf("flush summaries=%d merged=%v", len(done), done)
	}
	if len(tr.visits) != 0 {
		t.Fatalf("visit state not drained: %d", len(tr.visits))
	}
}

// 3b. Incident storm: 200 distinct cameras, same label, one window.
func TestGTIncidentStorm(t *testing.T) {
	settings := models.General{IncidentGrouping: models.IncidentGrouping{
		Enabled: models.BoolPtr(true), WindowSeconds: models.IntPtr(180),
	}}
	var core incidentCore
	now := time.Date(2026, 12, 16, 10, 0, 0, 0, time.UTC)
	v := core.step("cam-0", "person", settings, now)
	if v.action != incidentCandidate {
		t.Fatalf("first action=%v", v.action)
	}
	core.activate(v.id, []string{"webhook"})
	folded := 0
	for i := 1; i < 200; i++ {
		v = core.step(fmt.Sprintf("cam-%d", i), "person", settings, now.Add(time.Duration(i)*time.Second))
		if v.action == incidentFold {
			folded++
			if v.merged != folded || len(v.cameras) != folded+1 {
				t.Fatalf("fold merged=%d cameras=%d at %d", v.merged, len(v.cameras), folded)
			}
		}
	}
	if folded != 199 {
		t.Fatalf("folded=%d want 199", folded)
	}
	// Same-camera repeats are not folded nor counted.
	v = core.step("cam-0", "person", settings, now.Add(200*time.Second))
	if v.action != incidentNone {
		t.Fatalf("same-camera action=%v want none", v.action)
	}
	done := core.flushExpired(now.Add(200*time.Second + 181*time.Second))
	if len(done) != 1 || done[0].merged != 199 || len(done[0].cameras) != 200 {
		t.Fatalf("flush done=%d", len(done))
	}
}

// 3c. Hourly cap + cooldown counting under storm.
func TestGTCapCooldownStorm(t *testing.T) {
	now := time.Date(2026, 12, 16, 10, 0, 0, 0, time.UTC)
	cap30 := hourlyCapTracker{now: func() time.Time { return now }}
	allowed := 0
	for i := 0; i < 1000; i++ {
		if cap30.allow(30) {
			allowed++
		}
	}
	if allowed != 30 {
		t.Fatalf("hourly cap allowed=%d want 30", allowed)
	}
	var cd cooldownTracker
	settings := models.General{Cooldown: 60}
	cd.mu.Lock()
	first := cd.allowAt("front", settings, now)
	blocked := 0
	for i := 0; i < 999; i++ {
		if !cd.allowAt(fmt.Sprintf("cam-%d", i%10), settings, now.Add(10*time.Second)) {
			blocked++
		}
	}
	after := cd.allowAt("front", settings, now.Add(61*time.Second))
	cd.mu.Unlock()
	if !first || blocked != 999 || !after {
		t.Fatalf("cooldown first=%v blocked=%d after=%v", first, blocked, after)
	}
}

// 3d. Concurrent storm: parallel ledger + queue writers.
func TestGTConcurrentStorm(t *testing.T) {
	gtHistoryReset(t)
	SetHistoryRetention(2000)
	SetHistoryFile("")
	queueTestSetup(t, true)
	sender := queueStubSender("webhook", 0, failResult(503))
	qctx := queueContext{kind: queueKindAlert, eligible: true}
	var wg sync.WaitGroup
	for g := 0; g < 8; g++ {
		wg.Add(1)
		go func(g int) {
			defer wg.Done()
			for i := 0; i < 250; i++ {
				prependHistory(HistoryEntry{Camera: "front",
					ReviewID: fmt.Sprintf("rev-%d-%d", g, i), Decision: DecisionSent, OK: true})
				enqueueDelivery(qctx, sender, queueEvent(fmt.Sprintf("ev-%d-%d", g, i)),
					Delivery{Provider: "webhook", ErrorCategory: "http_5xx", HTTPStatus: 503})
			}
		}(g)
	}
	wg.Wait()
	if n := len(History()); n > 2000 {
		t.Fatalf("ledger len=%d over cap", n)
	}
	deliveryQueueMu.Lock()
	qn := len(deliveryQueue)
	deliveryQueueMu.Unlock()
	if qn != 100 {
		t.Fatalf("queue len=%d want 100", qn)
	}
}

// 4a. Restart: mutes (camera + global) survive via mute.json.
func TestGTRestartMutes(t *testing.T) {
	dir := t.TempDir()
	oldCfg := config.ConfigFile
	config.ConfigFile = filepath.Join(dir, "config.yml")
	t.Cleanup(func() {
		config.ConfigFile = oldCfg
		muteMu.Lock()
		mutes, muteReasons, globalMute, globalMuteReason = nil, nil, time.Time{}, ""
		muteMu.Unlock()
	})
	muteMu.Lock()
	mutes, muteReasons, globalMute = nil, nil, time.Time{}
	muteMu.Unlock()
	until := time.Now().Add(2 * time.Hour).Truncate(time.Second)
	if err := MuteCameraUntil("front", until); err != nil {
		t.Fatal(err)
	}
	MuteGlobalUntil(until.Add(time.Hour))
	// Simulate restart: wipe memory, load from disk.
	muteMu.Lock()
	mutes, muteReasons, globalMute, globalMuteReason = nil, nil, time.Time{}, ""
	muteMu.Unlock()
	LoadMutes()
	if muted, got := IsMuted("front"); !muted || !got.Equal(until) {
		t.Fatalf("camera mute after restart muted=%v until=%v want %v", muted, got, until)
	}
	if muted, got := GlobalMuted(); !muted || !got.Equal(until.Add(time.Hour)) {
		t.Fatalf("global mute after restart muted=%v until=%v", muted, got)
	}
	// Expired mute must not resurrect.
	if err := MuteCameraUntil("back", time.Now().Add(-time.Hour)); err != nil {
		t.Fatal(err)
	}
	muteMu.Lock()
	mutes, muteReasons, globalMute = nil, nil, time.Time{}
	muteMu.Unlock()
	LoadMutes()
	if muted, _ := IsMuted("back"); muted {
		t.Fatal("expired camera mute resurrected after restart")
	}
}

// 4b. Restart: grouping state is in-memory by design; first alert after
// restart rings again and no stale summary is owed.
func TestGTRestartGrouping(t *testing.T) {
	settings := models.General{
		VisitMerge:       "balanced",
		IncidentGrouping: models.IncidentGrouping{Enabled: models.BoolPtr(true)},
	}
	now := time.Date(2026, 12, 16, 10, 0, 0, 0, time.UTC)
	var visit visitTracker
	visit.check("front", "person", settings, now)
	if m, _, _ := visit.check("front", "person", settings, now.Add(time.Minute)); !m {
		t.Fatal("pre-restart repeat should merge")
	}
	var core incidentCore
	v := core.step("front", "person", settings, now)
	core.activate(v.id, []string{"webhook"})
	if v := core.step("side", "person", settings, now.Add(time.Minute)); v.action != incidentFold {
		t.Fatal("pre-restart cross-camera repeat should fold")
	}
	// Restart = fresh trackers (documented: open incident/visit dropped).
	var visit2 visitTracker
	if m, _, _ := visit2.check("front", "person", settings, now.Add(2*time.Minute)); m {
		t.Fatal("first alert after restart must ring, not merge")
	}
	var core2 incidentCore
	if v := core2.step("side", "person", settings, now.Add(2*time.Minute)); v.action != incidentCandidate || v.closed != nil {
		t.Fatalf("first incident alert after restart action=%v closed=%v", v.action, v.closed)
	}
}
