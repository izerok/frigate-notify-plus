package notifier

import (
	"net/http"
	"net/http/httptest"
	"sync/atomic"
	"testing"
	"time"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
)

// setupSignals installs one webhook profile pointing at a counting
// test server and resets every signal/profile store.
func setupSignals(t *testing.T) *atomic.Int32 {
	t.Helper()
	var hits atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		hits.Add(1)
		w.WriteHeader(http.StatusOK)
	}))
	t.Cleanup(srv.Close)
	orig := config.ConfigData
	origStatus := config.Internal.Status.Notifications.Webhook
	t.Cleanup(func() {
		config.ConfigData = orig
		config.Internal.Status.Notifications.Webhook = origStatus
	})
	config.ConfigData = config.Config{
		Frigate: models.Frigate{Server: "http://frigate.test"},
		Alerts: models.Alerts{
			Webhook: []models.Webhook{{
				AlertCommon: models.AlertCommon{Enabled: true},
				Server:      srv.URL, Method: "POST",
			}},
		},
	}
	config.Internal.Status.Notifications.Webhook = make([]models.NotifierStatus, 1)
	ClearHistory()
	t.Cleanup(ClearHistory)
	signalMu.Lock()
	classStates = map[string]ClassificationState{}
	audioOn = map[string]bool{}
	signalLastSent = map[string]time.Time{}
	signalMu.Unlock()
	signalFollowupMu.Lock()
	signalFollowupSeen = map[string]time.Time{}
	signalFollowupMu.Unlock()
	profileMu.Lock()
	profileActive, profileKnown = "", false
	profilePublished = ""
	profileMu.Unlock()
	transcriptionMu.Lock()
	transcriptionLines = nil
	transcriptionMu.Unlock()
	hourlyCap.reset()
	return &hits
}

func signalEntries() []HistoryEntry {
	var out []HistoryEntry
	for _, e := range History() {
		if KindOf(e) == KindSignal {
			out = append(out, e)
		}
	}
	return out
}

func TestClassificationSignalNoRuleIsSilent(t *testing.T) {
	hits := setupSignals(t)
	HandleClassificationState("front_door", "gate", "open")
	HandleClassificationState("front_door", "gate", "closed")
	if hits.Load() != 0 || len(History()) != 0 {
		t.Fatalf("no-rule classification notified: hits=%d history=%d", hits.Load(), len(History()))
	}
	states := ClassificationStates()
	if len(states) != 1 || states[0].State != "closed" {
		t.Fatalf("tracked states = %+v, want gate=closed", states)
	}
}

func TestClassificationSignalRuleEdgeAndStates(t *testing.T) {
	hits := setupSignals(t)
	config.ConfigData.Alerts.Signals.Classification = []models.ClassificationSignalRule{{
		Camera: "front_door", Model: "gate", States: []string{"open"},
	}}
	HandleClassificationState("front_door", "gate", "closed") // state not listed
	HandleClassificationState("back_yard", "gate", "open")    // wrong camera
	if hits.Load() != 0 {
		t.Fatalf("non-matching classification notified: hits=%d", hits.Load())
	}
	HandleClassificationState("front_door", "gate", "open")
	HandleClassificationState("front_door", "gate", "open") // not an edge
	if hits.Load() != 1 {
		t.Fatalf("matching classification hits=%d, want 1", hits.Load())
	}
	entries := signalEntries()
	if len(entries) != 1 || entries[0].Decision != DecisionSent ||
		entries[0].ReasonArgs["state"] != "open" || entries[0].ReasonArgs["previous_state"] != "closed" {
		t.Fatalf("signal entries = %+v", entries)
	}
}

func TestClassificationSignalCooldown(t *testing.T) {
	hits := setupSignals(t)
	config.ConfigData.Alerts.Signals.Classification = []models.ClassificationSignalRule{{
		Model: "gate", CooldownSeconds: models.IntPtr(300),
	}}
	HandleClassificationState("front_door", "gate", "open")
	HandleClassificationState("front_door", "gate", "closed")
	if hits.Load() != 1 {
		t.Fatalf("cooldown hits=%d, want 1", hits.Load())
	}
	entries := signalEntries()
	if len(entries) != 2 {
		t.Fatalf("entries=%d, want sent+suppressed", len(entries))
	}
	// Newest first: the suppressed one leads.
	if entries[0].Decision != DecisionSuppressed || entries[0].ReasonCode != ReasonSignalCooldown {
		t.Fatalf("cooldown entry = %+v", entries[0])
	}
}

func TestAudioSignalEdgeTypesAndCooldown(t *testing.T) {
	hits := setupSignals(t)
	config.ConfigData.Alerts.Signals.Audio = []models.AudioSignalRule{{
		Types: []string{"smoke_alarm"}, CooldownSeconds: models.IntPtr(0),
	}}
	HandleAudioSignal("kitchen", "speech", true) // type not listed
	HandleAudioSignal("kitchen", "smoke_alarm", true)
	HandleAudioSignal("kitchen", "smoke_alarm", true) // level repeat, no edge
	if hits.Load() != 1 {
		t.Fatalf("audio hits=%d, want 1", hits.Load())
	}
	HandleAudioSignal("kitchen", "smoke_alarm", false)
	HandleAudioSignal("kitchen", "smoke_alarm", true) // fresh edge, cooldown 0
	if hits.Load() != 2 {
		t.Fatalf("audio re-edge hits=%d, want 2", hits.Load())
	}
}

func TestProfileStateLedgerAndSource(t *testing.T) {
	setupSignals(t)
	RecordProfileState("none") // first sighting: seed only
	if len(History()) != 0 {
		t.Fatalf("first profile sighting recorded: %+v", History())
	}
	RecordProfileState("away") // external change
	RecordProfileState("away") // no change
	entries := History()
	if len(entries) != 1 || KindOf(entries[0]) != KindSystem ||
		entries[0].ReasonArgs["source"] != "external" ||
		entries[0].ReasonArgs["previous_profile"] != "none" {
		t.Fatalf("profile entries = %+v", entries)
	}
	NoteProfilePublished("night")
	RecordProfileState("night")
	entries = History()
	if len(entries) != 2 || entries[0].ReasonArgs["source"] != "local" {
		t.Fatalf("local profile entries = %+v", entries)
	}
	if active, known := ProfileActive(); !known || active != "night" {
		t.Fatalf("ProfileActive = %q,%v", active, known)
	}
}

func TestTrackedObjectSignalWriteBackAndFollowup(t *testing.T) {
	hits := setupSignals(t)
	// Original alert entry for the event.
	RecordHistory(models.Event{ID: "evt-1", Camera: "front_door", Label: "person"},
		[]string{"webhook"}, false, false)
	config.ConfigData.Alerts.Routing.Rules = []models.RoutingRule{{
		Name: "family", Sublabels: []string{"alice"},
		Targets: []models.RoutingTarget{{Provider: "webhook", Index: models.IntPtr(0)}},
	}}
	update := models.MQTTTrackedObjectUpdate{
		ID: "evt-1", Camera: "front_door", Label: "person",
		Type: "face", Name: "alice", Score: 0.93,
	}
	HandleTrackedObjectSignal(update)
	HandleTrackedObjectSignal(update) // duplicate: no second follow-up
	if hits.Load() != 1 {
		t.Fatalf("follow-up hits=%d, want 1", hits.Load())
	}
	var parent *HistoryEntry
	for i, e := range History() {
		if KindOf(e) == KindAlert {
			parent = &History()[i]
		}
	}
	if parent == nil || len(parent.Signals) != 1 || parent.Signals[0].Value != "alice" {
		t.Fatalf("write-back parent = %+v", parent)
	}
	signals := signalEntries()
	if len(signals) != 1 || signals[0].ParentID != parent.ID ||
		signals[0].ReasonArgs["rule"] != "family" {
		t.Fatalf("follow-up entries = %+v", signals)
	}

	// Unmatched value: write-back only, no notification, no new entry.
	before := len(History())
	HandleTrackedObjectSignal(models.MQTTTrackedObjectUpdate{
		ID: "evt-1", Camera: "front_door", Type: "lpr", Name: "ABC123", Score: 0.8,
	})
	if hits.Load() != 1 || len(History()) != before {
		t.Fatalf("unmatched lpr notified: hits=%d history %d->%d", hits.Load(), before, len(History()))
	}
	for _, e := range History() {
		if KindOf(e) == KindAlert && len(e.Signals) != 2 {
			t.Fatalf("parent signals after lpr = %+v", e.Signals)
		}
	}
}

func TestTranscriptionCaptureOptIn(t *testing.T) {
	setupSignals(t)
	RecordTranscription("front_door", "hello") // no schedule opted in
	if block := transcriptionPromptBlock(time.Now().Add(-time.Hour), time.Now().Add(time.Hour)); block != "" {
		t.Fatalf("transcription captured while off: %q", block)
	}
	config.ConfigData.Alerts.General.GenAI.Schedules = []models.GenAISchedule{{
		IncludeTranscription: models.BoolPtr(true),
	}}
	RecordTranscription("front_door", "package at the door")
	block := transcriptionPromptBlock(time.Now().Add(-time.Hour), time.Now().Add(time.Hour))
	if block == "" {
		t.Fatal("transcription block empty after opt-in capture")
	}
}
