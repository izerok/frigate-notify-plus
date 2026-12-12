package notifier

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
)

// setupActions isolates action state (secret + ack store in a temp
// dir), mutes and history, and restores everything afterwards.
func setupActions(t *testing.T) string {
	t.Helper()
	resetMuteState(t)
	dir := t.TempDir()
	origAlerts := config.ConfigData.Alerts
	t.Cleanup(func() {
		config.ConfigData.Alerts = origAlerts
		SetActionsStateDir("")
		ClearHistory()
	})
	config.ConfigData.Alerts.Bark = nil
	config.ConfigData.Alerts.Ntfy = nil
	config.ConfigData.Alerts.Gotify = nil
	config.ConfigData.Alerts.Actions.CallbackBaseURL = "http://192.0.2.10:8000"
	SetActionsStateDir(dir)
	ClearHistory()
	return dir
}

func TestActionTokenSignVerify(t *testing.T) {
	setupActions(t)
	token, err := SignActionToken(Action{Kind: ActionSilence, Camera: "front_door", ReviewID: "rev-1", Via: "ntfy"})
	if err != nil {
		t.Fatal(err)
	}
	action, nonce, err := verifyActionToken(token, time.Now())
	if err != nil {
		t.Fatal(err)
	}
	if action.Kind != ActionSilence || action.Camera != "front_door" || action.ReviewID != "rev-1" || action.Via != "ntfy" || nonce == "" {
		t.Errorf("verified action = %+v nonce=%q", action, nonce)
	}

	// Tampered payload or signature fails.
	parts := strings.Split(token, ".")
	if _, _, err := verifyActionToken(parts[0]+"x."+parts[1], time.Now()); err == nil {
		t.Error("tampered payload verified")
	}
	if _, _, err := verifyActionToken(parts[0]+"."+parts[1]+"x", time.Now()); err == nil {
		t.Error("tampered signature verified")
	}
	if _, _, err := verifyActionToken("not-a-token", time.Now()); err == nil {
		t.Error("garbage verified")
	}

	// Expired token fails.
	old, err := signActionTokenAt(Action{Kind: ActionAck, ReviewID: "rev-1"}, time.Now().Add(-100*time.Hour), time.Hour)
	if err != nil {
		t.Fatal(err)
	}
	if _, _, err := verifyActionToken(old, time.Now()); err == nil {
		t.Error("expired token verified")
	}
}

func TestActionSecretPersistenceAndRestoreInvalidation(t *testing.T) {
	dir := setupActions(t)
	token, err := SignActionToken(Action{Kind: ActionAck, ReviewID: "rev-9"})
	if err != nil {
		t.Fatal(err)
	}
	info, err := os.Stat(filepath.Join(dir, "actions_secret"))
	if err != nil {
		t.Fatalf("secret not persisted: %v", err)
	}
	if info.Mode().Perm() != 0o600 {
		t.Errorf("secret mode = %v, want 0600", info.Mode().Perm())
	}
	// Same dir after restart: token still verifies.
	SetActionsStateDir(dir)
	if _, _, err := verifyActionToken(token, time.Now()); err != nil {
		t.Errorf("token invalid after reload of same dir: %v", err)
	}
	// A restored backup lands without the secret: a fresh dir (new
	// secret) must reject buttons issued before the restore.
	SetActionsStateDir(t.TempDir())
	if _, _, err := verifyActionToken(token, time.Now()); err == nil {
		t.Error("pre-restore token verified against a fresh secret")
	}
}

func TestApplySignedActionReplay(t *testing.T) {
	setupActions(t)
	token, err := SignActionToken(Action{Kind: ActionSilence, Camera: "front_door", ReviewID: "rev-2", Via: "ntfy"})
	if err != nil {
		t.Fatal(err)
	}
	res, err := ApplySignedAction(token, "callback")
	if err != nil || res.State != "muted_camera" || res.Already {
		t.Fatalf("first apply = %+v, %v", res, err)
	}
	_, until1 := IsMuted("front_door")
	// Replay: current state, no extension, no second ledger entry.
	res, err = ApplySignedAction(token, "callback")
	if err != nil || !res.Already {
		t.Fatalf("replay = %+v, %v", res, err)
	}
	_, until2 := IsMuted("front_door")
	if !until1.Equal(until2) {
		t.Errorf("replay extended mute: %v -> %v", until1, until2)
	}
	actions := 0
	for _, e := range History() {
		if e.Kind == KindAction {
			actions++
			if e.ReasonArgs["via"] != "ntfy" {
				t.Errorf("action entry via = %q, want ntfy", e.ReasonArgs["via"])
			}
		}
	}
	if actions != 1 {
		t.Errorf("action ledger entries = %d, want 1", actions)
	}
}

func TestApplyActionKinds(t *testing.T) {
	setupActions(t)

	res, err := ApplyAction(Action{Kind: ActionSnooze, Camera: "front_door"}, "telegram")
	if err != nil || res.MutedUntil == nil {
		t.Fatalf("snooze = %+v, %v", res, err)
	}
	if d := time.Until(*res.MutedUntil); d < 29*time.Minute || d > 31*time.Minute {
		t.Errorf("snooze until in %v, want ~30m", d)
	}
	if _, err := ApplyAction(Action{Kind: ActionRestore, Camera: "front_door"}, "telegram"); err != nil {
		t.Fatal(err)
	}
	if muted, _ := IsMuted("front_door"); muted {
		t.Error("restore did not clear camera mute")
	}

	res, err = ApplyAction(Action{Kind: ActionSilenceMorning, Camera: "garage"}, "ntfy")
	if err != nil || res.MutedUntil == nil || res.MutedUntil.Hour() != 7 {
		t.Fatalf("silence_morning = %+v, %v", res, err)
	}
	ApplyAction(Action{Kind: ActionRestore, Camera: "garage"}, "ntfy")

	res, err = ApplyAction(Action{Kind: ActionSilenceAll}, "gotify")
	if err != nil || res.State != "muted_global" {
		t.Fatalf("silence_all = %+v, %v", res, err)
	}
	if muted, _ := GlobalMuted(); !muted {
		t.Error("global mute not applied")
	}
	if _, err := ApplyAction(Action{Kind: ActionRestore}, "gotify"); err != nil {
		t.Fatal(err)
	}
	if muted, _ := GlobalMuted(); muted {
		t.Error("global restore did not clear")
	}

	if _, err := ApplyAction(Action{Kind: ActionAck}, "ntfy"); err == nil {
		t.Error("ack without review id accepted")
	}
	if _, err := ApplyAction(Action{Kind: "bogus"}, "ntfy"); err == nil {
		t.Error("unknown kind accepted")
	}
	if _, err := ApplyAction(Action{Kind: ActionSilence}, "ntfy"); err == nil {
		t.Error("silence without camera accepted")
	}
}

func TestAckLedgerAndHeldCancel(t *testing.T) {
	setupActions(t)
	// An alert entry for the review, then a pending hold.
	ev := ledgerEvent("rev-ack")
	RecordHistory(ev, []string{"ntfy"}, false, false)
	registerHeld([]models.Event{ev}, []alertSender{{name: "webhook", index: 0}}, "")
	if !HasHeld("rev-ack") {
		t.Fatal("hold not registered")
	}
	t.Cleanup(func() { claimHeld("rev-ack") })

	res, err := ApplyAction(Action{Kind: ActionAck, Camera: "front_door", ReviewID: "rev-ack"}, "ntfy")
	if err != nil || !res.Acked || res.Already {
		t.Fatalf("ack = %+v, %v", res, err)
	}
	if HasHeld("rev-ack") {
		t.Error("ack did not cancel the hold")
	}
	if !IsAcked("rev-ack") {
		t.Error("ack not stored")
	}
	var alertEntry, actionEntry, heldDrop *HistoryEntry
	for i, e := range History() {
		switch {
		case e.Kind == KindAlert:
			alertEntry = &History()[i]
		case e.Kind == KindAction:
			actionEntry = &History()[i]
		case e.ReasonCode == ReasonAckedSuppressed:
			heldDrop = &History()[i]
		}
	}
	if alertEntry == nil || !alertEntry.Acked || alertEntry.AckedVia != "ntfy" || alertEntry.AckedAt == nil {
		t.Errorf("alert entry ack fields = %+v", alertEntry)
	}
	if actionEntry == nil || actionEntry.ReasonArgs["action"] != "ack" {
		t.Errorf("action entry = %+v", actionEntry)
	}
	if heldDrop == nil || heldDrop.Decision != DecisionSuppressed {
		t.Errorf("held drop entry = %+v", heldDrop)
	}

	// Second ack is idempotent.
	res, err = ApplyAction(Action{Kind: ActionAck, ReviewID: "rev-ack"}, "telegram")
	if err != nil || !res.Already {
		t.Errorf("second ack = %+v, %v", res, err)
	}
}

func TestAckSuppressesEscalation(t *testing.T) {
	setupActions(t)
	origRouting := config.ConfigData.Alerts.Routing
	t.Cleanup(func() { config.ConfigData.Alerts.Routing = origRouting })
	config.ConfigData.Alerts.Routing.Escalation = []models.EscalationRule{{
		MinThreat: models.IntPtr(1),
		Targets:   []models.RoutingTarget{{Provider: "webhook", Index: models.IntPtr(0)}},
	}}
	ev := ledgerEvent("rev-esc")
	ev.Extra.IsGenAIUpdate = true
	ev.Extra.GenAIThreatLevel = "Critical"
	if _, err := ApplyAction(Action{Kind: ActionAck, Camera: "front_door", ReviewID: "rev-esc"}, "ntfy"); err != nil {
		t.Fatal(err)
	}
	escalateIfNeeded([]models.Event{ev})
	found := false
	for _, e := range History() {
		if e.Kind == KindEscalation && e.ReasonCode == ReasonAckedSuppressed && e.Decision == DecisionSuppressed {
			found = true
		}
		if e.Kind == KindEscalation && e.Decision == DecisionSent {
			t.Error("escalation sent despite ack")
		}
	}
	if !found {
		t.Errorf("no acked_suppressed escalation entry; history=%+v", History())
	}
}

func TestActionButtonsFor(t *testing.T) {
	if got := actionButtonsFor(nil, DefaultActionButtons, 3); strings.Join(got, ",") != "ack,silence,silence_morning" {
		t.Errorf("default = %v", got)
	}
	if got := actionButtonsFor([]string{"snooze", "bogus", "snooze", "ack", "restore", "silence"}, DefaultActionButtons, 3); strings.Join(got, ",") != "snooze,ack,restore" {
		t.Errorf("custom capped/deduped = %v", got)
	}
}
