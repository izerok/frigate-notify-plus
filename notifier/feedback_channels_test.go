package notifier

import (
	"strings"
	"testing"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
)

// Default button sets must not gain feedback buttons: useful /
// false_alarm appear only where a profile explicitly selects them.
func TestFeedbackDefaultButtonSetsUnchanged(t *testing.T) {
	for _, set := range [][]string{DefaultActionButtons, DefaultTelegramButtons} {
		for _, kind := range set {
			if kind == ActionUseful || kind == ActionFalseAlarm {
				t.Errorf("default set %v contains feedback kind %q", set, kind)
			}
		}
	}
}

func TestTelegramFeedbackButtons(t *testing.T) {
	setupFeedback(t)
	resetMuteState(t)
	seedSent("rev-chan", "front_door", "person", nil, 0, true, feedbackTestNow)
	profile := models.Telegram{
		ButtonsEnabled: true,
		ActionButtons:  []string{ActionAck, ActionUseful, ActionFalseAlarm, ActionSilence},
	}
	got := keyboardData(t, profile, actionEvent())
	want := []string{"fn1:a:rev-chan", "fn1:u:rev-chan", "fn1:f:rev-chan", "fn1:m:c:1h:front_door"}
	if strings.Join(got, ",") != strings.Join(want, ",") {
		t.Fatalf("keyboard = %v, want %v", got, want)
	}
	// No review id -> feedback buttons drop, others stay.
	ev := actionEvent()
	ev.Extra.ReviewID = ""
	got = keyboardData(t, profile, ev)
	if strings.Join(got, ",") != "fn1:m:c:1h:front_door" {
		t.Errorf("no-review keyboard = %v", got)
	}
	// Tap false_alarm, then useful: verdict follows, ack untouched.
	cb, err := parseTelegramCallback("fn1:f:rev-chan")
	if err != nil {
		t.Fatal(err)
	}
	toast, kb := applyTelegramCallback(cb)
	if rec, ok := FeedbackFor("rev-chan"); !ok || rec.Verdict != FeedbackFalseAlarm || rec.Via != "telegram" {
		t.Errorf("after f tap: %+v ok=%v", rec, ok)
	}
	if kb == nil || !strings.Contains(toast, "误报") {
		t.Errorf("toast/kb = %q/%v", toast, kb)
	}
	if IsAcked("rev-chan") {
		t.Error("feedback tap acked the review")
	}
	cb, _ = parseTelegramCallback("fn1:u:rev-chan")
	applyTelegramCallback(cb)
	if rec, _ := FeedbackFor("rev-chan"); rec.Verdict != FeedbackUseful {
		t.Errorf("after u tap: %+v", rec)
	}
	// Checked state renders on the current verdict button.
	markup := telegramKeyboard(profile, actionEvent())
	found := false
	for _, row := range markup.InlineKeyboard {
		for _, btn := range row {
			if btn.CallbackData != nil && *btn.CallbackData == "fn1:u:rev-chan" &&
				strings.HasPrefix(btn.Text, "✓") {
				found = true
			}
		}
	}
	if !found {
		t.Error("current verdict button not checked")
	}
	// Feedback disabled: buttons drop from the keyboard.
	config.ConfigData.Alerts.Feedback.Enabled = models.BoolPtr(false)
	got = keyboardData(t, profile, actionEvent())
	if strings.Join(got, ",") != "fn1:a:rev-chan,fn1:m:c:1h:front_door" {
		t.Errorf("disabled-feedback keyboard = %v", got)
	}
	for _, data := range []string{"fn1:u:", "fn1:f:", "fn1:u"} {
		if _, err := parseTelegramCallback(data); err == nil {
			t.Errorf("parse %q should fail", data)
		}
	}
}

func TestSignedFeedbackTokenAndChannels(t *testing.T) {
	setupFeedback(t)
	setupActions(t)
	// setupActions resets alerts; restore feedback + callback config.
	config.ConfigData.Alerts.Feedback.Enabled = models.BoolPtr(true)
	seedSent("rev-chan", "front_door", "person", nil, 0, true, feedbackTestNow)

	token, err := SignActionToken(Action{Kind: ActionFalseAlarm, Camera: "front_door", ReviewID: "rev-chan", Via: "ntfy"})
	if err != nil {
		t.Fatal(err)
	}
	res, err := ApplySignedAction(token, "callback")
	if err != nil {
		t.Fatal(err)
	}
	if res.Feedback != FeedbackFalseAlarm || res.State != FeedbackFalseAlarm {
		t.Errorf("signed feedback result = %+v", res)
	}
	if rec, ok := FeedbackFor("rev-chan"); !ok || rec.Via != "ntfy" {
		t.Errorf("record = %+v ok=%v", rec, ok)
	}
	// Replay reports current state, changes nothing.
	res, err = ApplySignedAction(token, "callback")
	if err != nil || !res.Already || res.Feedback != FeedbackFalseAlarm {
		t.Errorf("replay = %+v err=%v", res, err)
	}

	// ntfy header carries both feedback buttons when selected, and
	// neither clears the notification (the other stays tappable).
	ntfyProfile := models.Ntfy{ActionButtons: []string{ActionUseful, ActionFalseAlarm, ActionAck}}
	header := ntfyActionHeader(ntfyProfile, actionEvent())
	if strings.Count(header, "http,") != 3 {
		t.Errorf("ntfy actions = %q", header)
	}
	if strings.Count(header, "clear=true") != 1 {
		t.Errorf("only ack may clear: %q", header)
	}
	// Gotify buttons likewise; no review id drops feedback + ack.
	gotifyProfile := models.Gotify{ActionButtons: []string{ActionUseful, ActionFalseAlarm, ActionSilence}}
	buttons := gotifyActionButtons(gotifyProfile, actionEvent())
	if len(buttons) != 3 {
		t.Fatalf("gotify buttons = %d", len(buttons))
	}
	ev := actionEvent()
	ev.Extra.ReviewID = ""
	if buttons := gotifyActionButtons(gotifyProfile, ev); len(buttons) != 1 {
		t.Errorf("gotify no-review buttons = %d, want silence only", len(buttons))
	}
	if header := ntfyActionHeader(ntfyProfile, ev); header != "" {
		t.Errorf("ntfy no-review header = %q, want empty", header)
	}
}
