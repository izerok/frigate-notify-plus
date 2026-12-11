package notifier

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/izerok/frigate-notify-plus/models"
)

// resetMuteState clears camera + global mutes for a test and restores the
// previous state afterwards (setupMuteDir only handles the file location).
func resetMuteState(t *testing.T) {
	t.Helper()
	setupMuteDir(t)
	muteMu.Lock()
	origGlobal := globalMute
	globalMute = time.Time{}
	muteMu.Unlock()
	t.Cleanup(func() {
		muteMu.Lock()
		globalMute = origGlobal
		muteMu.Unlock()
	})
}

func keyboardData(t *testing.T, profile models.Telegram, event models.Event) []string {
	t.Helper()
	markup := telegramKeyboard(profile, event)
	if markup == nil {
		return nil
	}
	var data []string
	for _, row := range markup.InlineKeyboard {
		for _, btn := range row {
			if btn.CallbackData == nil {
				t.Fatalf("button %q has no callback_data", btn.Text)
			}
			if len(*btn.CallbackData) > telegramCallbackMaxBytes {
				t.Fatalf("callback_data %q exceeds %d bytes", *btn.CallbackData, telegramCallbackMaxBytes)
			}
			data = append(data, *btn.CallbackData)
		}
	}
	return data
}

func TestTelegramKeyboardStates(t *testing.T) {
	resetMuteState(t)
	profile := models.Telegram{ChatID: 1, Token: "tok", ButtonsEnabled: true}
	event := models.Event{Camera: "front_door"}

	// Buttons off -> no keyboard.
	off := profile
	off.ButtonsEnabled = false
	if got := keyboardData(t, off, event); got != nil {
		t.Errorf("buttons disabled: got %v, want nil", got)
	}
	// Camera-less event (scheduled summary) -> no keyboard.
	if got := keyboardData(t, profile, models.Event{}); got != nil {
		t.Errorf("summary event: got %v, want nil", got)
	}
	// Action set.
	got := keyboardData(t, profile, event)
	want := []string{"fn1:m:c:1h:front_door", "fn1:m:c:am:front_door", "fn1:m:g:1h"}
	if strings.Join(got, ",") != strings.Join(want, ",") {
		t.Errorf("action keyboard = %v, want %v", got, want)
	}
	// Test notification -> path-check button only.
	testEvent := event
	testEvent.Extra.IsTest = true
	if got := keyboardData(t, profile, testEvent); len(got) != 1 || got[0] != "fn1:t:0" {
		t.Errorf("test keyboard = %v, want [fn1:t:0]", got)
	}
	// Camera muted -> state/restore form.
	if _, err := MuteCamera("front_door", 30); err != nil {
		t.Fatal(err)
	}
	if got := keyboardData(t, profile, event); len(got) != 1 || got[0] != "fn1:r:c:front_door" {
		t.Errorf("muted keyboard = %v, want [fn1:r:c:front_door]", got)
	}
	// Global mute wins over per-camera.
	MuteGlobalUntil(time.Now().Add(time.Hour))
	if got := keyboardData(t, profile, event); len(got) != 1 || got[0] != "fn1:r:g" {
		t.Errorf("global-muted keyboard = %v, want [fn1:r:g]", got)
	}
	UnmuteGlobal()
	UnmuteCamera("front_door")
	// Over-long camera name degrades to no keyboard, never a broken send.
	long := models.Event{Camera: strings.Repeat("very_long_camera_name_", 4)}
	if got := keyboardData(t, profile, long); got != nil {
		t.Errorf("long camera: got %v, want nil", got)
	}
}

func TestParseTelegramCallback(t *testing.T) {
	valid := map[string]telegramCallback{
		"fn1:m:c:1h:front_door": {action: "m", scope: "c", dur: "1h", camera: "front_door"},
		"fn1:m:c:am:garage":     {action: "m", scope: "c", dur: "am", camera: "garage"},
		"fn1:m:g:1h":            {action: "m", scope: "g", dur: "1h"},
		"fn1:r:c:front_door":    {action: "r", scope: "c", camera: "front_door"},
		"fn1:r:g":               {action: "r", scope: "g"},
		"fn1:t:1":               {action: "t", testTo: "1"},
		"fn1:m:c:1h:cam:era":    {action: "m", scope: "c", dur: "1h", camera: "cam:era"},
	}
	for data, want := range valid {
		got, err := parseTelegramCallback(data)
		if err != nil || got != want {
			t.Errorf("parse %q = %+v, %v; want %+v", data, got, err, want)
		}
	}
	for _, data := range []string{"", "fn1", "fn2:m:g:1h", "fn1:m:c:9h:cam", "fn1:m:c:1h:", "fn1:m:g:am", "fn1:r:x", "fn1:t:2", "fn1:z:g"} {
		if _, err := parseTelegramCallback(data); err == nil {
			t.Errorf("parse %q should fail", data)
		}
	}
}

func TestApplyTelegramCallback(t *testing.T) {
	resetMuteState(t)

	toast, kb := applyTelegramCallback(telegramCallback{action: "m", scope: "c", dur: "1h", camera: "front_door"})
	if muted, _ := IsMuted("front_door"); !muted {
		t.Error("camera mute not applied")
	}
	if !strings.Contains(toast, "front_door") || kb == nil {
		t.Errorf("toast/keyboard = %q/%v", toast, kb)
	}
	applyTelegramCallback(telegramCallback{action: "r", scope: "c", camera: "front_door"})
	if muted, _ := IsMuted("front_door"); muted {
		t.Error("camera restore not applied")
	}

	applyTelegramCallback(telegramCallback{action: "m", scope: "g", dur: "1h"})
	if muted, _ := GlobalMuted(); !muted {
		t.Error("global mute not applied")
	}
	applyTelegramCallback(telegramCallback{action: "r", scope: "g"})
	if muted, _ := GlobalMuted(); muted {
		t.Error("global restore not applied")
	}

	// Test tap never mutes.
	applyTelegramCallback(telegramCallback{action: "t", testTo: "0"})
	if muted, _ := GlobalMuted(); muted {
		t.Error("test tap must not mute")
	}
	if muted, _ := IsMuted("front_door"); muted {
		t.Error("test tap must not mute a camera")
	}
}

func TestMuteUntilMorning(t *testing.T) {
	loc := time.Local
	cases := []struct{ now, want time.Time }{
		{time.Date(2026, 12, 11, 22, 30, 0, 0, loc), time.Date(2026, 12, 12, 7, 0, 0, 0, loc)},
		{time.Date(2026, 12, 11, 6, 30, 0, 0, loc), time.Date(2026, 12, 11, 7, 0, 0, 0, loc)},
		{time.Date(2026, 12, 11, 7, 0, 0, 0, loc), time.Date(2026, 12, 12, 7, 0, 0, 0, loc)},
	}
	for _, tc := range cases {
		if got := muteUntilMorning(tc.now); !got.Equal(tc.want) {
			t.Errorf("muteUntilMorning(%v) = %v, want %v", tc.now, got, tc.want)
		}
	}
}

func TestGlobalMutePersistenceAndLegacyFile(t *testing.T) {
	dir := resetMuteStateDir(t)

	// Legacy flat file loads as camera mutes.
	legacy := `{"front_door":"` + time.Now().Add(time.Hour).Format(time.RFC3339) + `"}`
	if err := os.WriteFile(filepath.Join(dir, "mute.json"), []byte(legacy), 0644); err != nil {
		t.Fatal(err)
	}
	LoadMutes()
	if muted, _ := IsMuted("front_door"); !muted {
		t.Error("legacy mute file not loaded")
	}

	// Global mute persists across reload, camera mutes survive the format.
	MuteGlobalUntil(time.Now().Add(2 * time.Hour))
	LoadMutes()
	if muted, _ := GlobalMuted(); !muted {
		t.Error("global mute not persisted")
	}
	if muted, _ := IsMuted("front_door"); !muted {
		t.Error("camera mute lost across format upgrade")
	}
	entries := ListMutes()
	if len(entries) != 2 || entries[0].Scope != "global" || entries[1].Scope != "camera" {
		t.Errorf("ListMutes = %+v, want global first then camera", entries)
	}
}

// resetMuteStateDir is resetMuteState plus the temp dir path.
func resetMuteStateDir(t *testing.T) string {
	t.Helper()
	dir := setupMuteDir(t)
	muteMu.Lock()
	origGlobal := globalMute
	globalMute = time.Time{}
	muteMu.Unlock()
	t.Cleanup(func() {
		muteMu.Lock()
		globalMute = origGlobal
		muteMu.Unlock()
	})
	return dir
}
