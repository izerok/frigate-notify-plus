package controls

import (
	"os"
	"path/filepath"
	"testing"

	"github.com/izerok/frigate-notify-plus/config"
)

// freshStore points the store at a temp dir and loads defaults.
func freshStore(t *testing.T) string {
	t.Helper()
	dir := t.TempDir()
	config.ConfigFile = filepath.Join(dir, "config.yml")
	changeListeners = nil
	LoadSwitches()
	return dir
}

func TestDefaultsOnMissingFile(t *testing.T) {
	dir := freshStore(t)
	if _, err := os.Stat(filepath.Join(dir, "switches.json")); err != nil {
		t.Fatalf("switches.json was not written on first load: %v", err)
	}
	sw, ok := GetSwitch("global")
	if !ok {
		t.Fatal("global switch missing after load")
	}
	if !sw.Enabled {
		t.Fatal("global switch must default to ON")
	}
	if sw.AID != 2 {
		t.Fatalf("global aid = %d, want 2", sw.AID)
	}
	if !GlobalEnabled() {
		t.Fatal("GlobalEnabled must be true by default")
	}
	if !config.Internal.Status.Notifications.Enabled {
		t.Fatal("legacy in-memory flag must mirror the stored global switch")
	}
}

func TestSetPersistsAcrossReload(t *testing.T) {
	freshStore(t)
	if _, err := SetSwitch("global", false, SourceAPI); err != nil {
		t.Fatal(err)
	}
	// Simulate a restart: reload from disk.
	LoadSwitches()
	if GlobalEnabled() {
		t.Fatal("global switch OFF did not survive reload")
	}
	if config.Internal.Status.Notifications.Enabled {
		t.Fatal("legacy in-memory flag did not follow the persisted global switch")
	}
	sw, _ := GetSwitch("global")
	if sw.LastCommandSource != SourceAPI {
		t.Fatalf("last_command_source = %q, want API", sw.LastCommandSource)
	}
}

func TestAIDNeverReused(t *testing.T) {
	freshStore(t)
	a, err := CreateSwitch("First", "first", Target{Kind: TargetAll})
	if err != nil {
		t.Fatal(err)
	}
	if a.AID != 100 {
		t.Fatalf("first custom aid = %d, want 100", a.AID)
	}
	if _, err := DeleteSwitch("first"); err != nil {
		t.Fatal(err)
	}
	b, err := CreateSwitch("Second", "second", Target{Kind: TargetAll})
	if err != nil {
		t.Fatal(err)
	}
	if b.AID != 101 {
		t.Fatalf("aid after delete = %d, want 101 (never reuse)", b.AID)
	}
}

func TestSlugAndTargetValidation(t *testing.T) {
	freshStore(t)
	bad := []struct {
		slug   string
		target Target
	}{
		{"Camera_1", Target{Kind: TargetAll}},             // uppercase
		{"has space", Target{Kind: TargetAll}},            // space
		{"camera_x", Target{Kind: TargetAll}},             // reserved prefix
		{"global", Target{Kind: TargetAll}},               // reserved name
		{"ok", Target{Kind: "zone", ID: "x"}},             // unknown kind
		{"ok", Target{Kind: TargetCamera}},                // camera needs id
		{"ok", Target{Kind: TargetAll, ID: "x"}},          // all takes no id
		{"ok", Target{Kind: TargetChannel, ID: "nope"}},   // channel needs provider#index
		{"ok", Target{Kind: TargetChannel, ID: "nope#0"}}, // unknown provider
	}
	for _, tc := range bad {
		if _, err := CreateSwitch("X", tc.slug, tc.target); err == nil {
			t.Fatalf("CreateSwitch(%q, %+v) must fail", tc.slug, tc.target)
		}
	}
	if _, err := CreateSwitch("OK", "ok", Target{Kind: TargetChannel, ID: "telegram#0"}); err != nil {
		t.Fatalf("valid channel target rejected: %v", err)
	}
	if _, err := CreateSwitch("Dupe", "ok", Target{Kind: TargetAll}); err == nil {
		t.Fatal("duplicate slug must fail")
	}
}

func TestCameraEnsureAndPrune(t *testing.T) {
	freshStore(t)
	if !EnsureCameraSwitch("front_door") {
		t.Fatal("first sight of a camera must create its switch")
	}
	if EnsureCameraSwitch("front_door") {
		t.Fatal("second sight must not recreate the switch")
	}
	sw, ok := GetSwitch("camera_front_door")
	if !ok || sw.Type != TypeCamera || sw.AID != 10 {
		t.Fatalf("camera switch = %+v, ok=%v", sw, ok)
	}
	if !CameraEnabled("front_door") {
		t.Fatal("camera switch must default to ON")
	}
	if !CameraEnabled("never_seen") {
		t.Fatal("unknown camera must read as ON")
	}
	pruned := PruneCameraSwitches([]string{"garage"})
	if len(pruned) != 1 || pruned[0] != "camera_front_door" {
		t.Fatalf("pruned = %v, want [camera_front_door]", pruned)
	}
	if _, ok := GetSwitch("camera_front_door"); ok {
		t.Fatal("pruned camera switch still present")
	}
}

func TestChannelGate(t *testing.T) {
	freshStore(t)
	if !ChannelEnabled("telegram", 0) {
		t.Fatal("channel with no switch must be enabled")
	}
	sw, err := CreateSwitch("TG off", "tg_off", Target{Kind: TargetChannel, ID: "telegram#0"})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := SetSwitch(sw.Slug, false, SourceAPI); err != nil {
		t.Fatal(err)
	}
	if ChannelEnabled("telegram", 0) {
		t.Fatal("telegram#0 must be disabled while its switch is OFF")
	}
	if !ChannelEnabled("telegram", 1) {
		t.Fatal("telegram#1 must be unaffected")
	}
	if !ChannelEnabled("webhook", 0) {
		t.Fatal("unrelated channel must be unaffected")
	}
}

func TestBuiltinRenameDeleteRejected(t *testing.T) {
	freshStore(t)
	if _, err := RenameSwitch("global", "Nope"); err == nil {
		t.Fatal("renaming the global switch must fail")
	}
	if _, err := DeleteSwitch("global"); err == nil {
		t.Fatal("deleting the global switch must fail")
	}
	if _, err := SetSwitch("nope", true, SourceAPI); err == nil {
		t.Fatal("setting an unknown switch must fail")
	}
}

func TestChangeListeners(t *testing.T) {
	freshStore(t)
	var got []string
	RegisterChangeListener(func(sw Switch, kind ChangeKind, source string) {
		got = append(got, string(rune('0'+int(kind)))+":"+sw.Slug+":"+source)
	})
	if _, err := SetSwitch("global", false, SourceMQTT); err != nil {
		t.Fatal(err)
	}
	if _, err := CreateSwitch("X", "x", Target{Kind: TargetAll}); err != nil {
		t.Fatal(err)
	}
	if len(got) != 2 || got[0] != "0:global:MQTT" || got[1] != "1:x:控制台" {
		t.Fatalf("listener calls = %v, want [0:global:MQTT 1:x:控制台]", got)
	}
}

func TestCorruptFileFallsBackToDefaults(t *testing.T) {
	dir := t.TempDir()
	config.ConfigFile = filepath.Join(dir, "config.yml")
	if err := os.WriteFile(filepath.Join(dir, "switches.json"), []byte("{not json"), 0644); err != nil {
		t.Fatal(err)
	}
	changeListeners = nil
	LoadSwitches()
	if !GlobalEnabled() {
		t.Fatal("corrupt file must fall back to global ON")
	}
	// The corrupt file is left alone for hand repair.
	if b, _ := os.ReadFile(filepath.Join(dir, "switches.json")); string(b) != "{not json" {
		t.Fatal("corrupt file must not be overwritten on load")
	}
}
