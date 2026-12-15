package controls

import (
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/izerok/frigate-notify-plus/config"
)

// freshStore points the store at a temp dir and loads defaults.
func freshStore(t *testing.T) string {
	t.Helper()
	dir := t.TempDir()
	config.ConfigFile = filepath.Join(dir, "config.yml")
	changeListeners = nil
	sceneListeners = nil
	sensorListeners = nil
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
		{"ok", Target{Kind: TargetInstant, ID: "x"}},      // instant takes no id
		{"ok", Target{Kind: TargetScheduled, ID: "x"}},    // scheduled takes no id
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
	if _, err := CreateSwitch("Instant", "instant_ok", Target{Kind: TargetInstant}); err != nil {
		t.Fatalf("valid instant target rejected: %v", err)
	}
	if _, err := CreateSwitch("Scheduled", "sched_ok", Target{Kind: TargetScheduled}); err != nil {
		t.Fatalf("valid scheduled target rejected: %v", err)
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

func TestDeleteCameraSwitch(t *testing.T) {
	freshStore(t)
	// The structure notification is what removes the HomeKit accessory
	// and clears the MQTT retained state, so the test captures it.
	var got []string
	RegisterChangeListener(func(sw Switch, kind ChangeKind, source string) {
		if kind == ChangeStructure {
			got = append(got, sw.Slug)
		}
	})
	if !EnsureCameraSwitch("old_cam") {
		t.Fatal("camera switch must be created on first sight")
	}
	got = nil // drop the creation notification; the delete is what matters
	sw, err := DeleteSwitch("camera_old_cam")
	if err != nil {
		t.Fatalf("DeleteSwitch(camera) must succeed, got: %v", err)
	}
	if sw.Slug != "camera_old_cam" {
		t.Fatalf("deleted slug = %q", sw.Slug)
	}
	if _, ok := GetSwitch("camera_old_cam"); ok {
		t.Fatal("deleted camera switch still present")
	}
	if len(got) != 1 || got[0] != "camera_old_cam" {
		t.Fatalf("structure notifications after delete = %v, want [camera_old_cam]", got)
	}
	got = nil
	// The global switch stays undeletable, and a re-created camera gets a
	// fresh aid (never reused).
	if _, err := DeleteSwitch("global"); err == nil {
		t.Fatal("global switch must stay undeletable")
	}
	if !EnsureCameraSwitch("old_cam") {
		t.Fatal("a deleted camera must be re-created on next sight")
	}
	sw, _ = GetSwitch("camera_old_cam")
	if sw.AID == 10 {
		t.Fatalf("re-created camera reused aid 10")
	}
	if len(got) != 1 || got[0] != "camera_old_cam" {
		t.Fatalf("structure notifications after re-create = %v, want [camera_old_cam]", got)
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

func TestInstantGate(t *testing.T) {
	freshStore(t)
	if !InstantEnabled() {
		t.Fatal("instant with no switch must be enabled")
	}
	if !ScheduledEnabled() {
		t.Fatal("scheduled with no switch must be enabled")
	}
	off, err := CreateSwitch("Instant off", "instant_off", Target{Kind: TargetInstant})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := SetSwitch(off.Slug, false, SourceAPI); err != nil {
		t.Fatal(err)
	}
	if InstantEnabled() {
		t.Fatal("instant must be disabled while its switch is OFF")
	}
	if !ScheduledEnabled() {
		t.Fatal("an instant switch must not affect the scheduled gate")
	}
	if _, err := CreateSwitch("Instant on", "instant_on", Target{Kind: TargetInstant}); err != nil {
		t.Fatal(err)
	}
	if InstantEnabled() {
		t.Fatal("a second instant switch ON must not override the OFF one (AND semantics)")
	}
	if _, err := SetSwitch(off.Slug, true, SourceAPI); err != nil {
		t.Fatal(err)
	}
	if !InstantEnabled() {
		t.Fatal("instant must be enabled once all instant switches are ON")
	}
}

func TestScheduledGate(t *testing.T) {
	freshStore(t)
	if !ScheduledEnabled() {
		t.Fatal("scheduled with no switch must be enabled")
	}
	off, err := CreateSwitch("Scheduled off", "sched_off", Target{Kind: TargetScheduled})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := SetSwitch(off.Slug, false, SourceAPI); err != nil {
		t.Fatal(err)
	}
	if ScheduledEnabled() {
		t.Fatal("scheduled must be disabled while its switch is OFF")
	}
	if !InstantEnabled() {
		t.Fatal("a scheduled switch must not affect the instant gate")
	}
	if _, err := CreateSwitch("Scheduled on", "sched_on", Target{Kind: TargetScheduled}); err != nil {
		t.Fatal(err)
	}
	if ScheduledEnabled() {
		t.Fatal("a second scheduled switch ON must not override the OFF one (AND semantics)")
	}
	if _, err := SetSwitch(off.Slug, true, SourceAPI); err != nil {
		t.Fatal(err)
	}
	if !ScheduledEnabled() {
		t.Fatal("scheduled must be enabled once all scheduled switches are ON")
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
	if len(got) != 2 || got[0] != "0:global:MQTT" || got[1] != "1:x:console" {
		t.Fatalf("listener calls = %v, want [0:global:MQTT 1:x:console]", got)
	}
}

func TestRenameNotifiesListeners(t *testing.T) {
	freshStore(t)
	var got []string
	RegisterChangeListener(func(sw Switch, kind ChangeKind, source string) {
		got = append(got, string(rune('0'+int(kind)))+":"+sw.Slug+":"+sw.Name)
	})
	if _, err := CreateSwitch("Old", "ren", Target{Kind: TargetAll}); err != nil {
		t.Fatal(err)
	}
	if _, err := RenameSwitch("ren", "New"); err != nil {
		t.Fatal(err)
	}
	if len(got) != 2 || got[0] != "1:ren:Old" || got[1] != "2:ren:New" {
		t.Fatalf("listener calls = %v, want [1:ren:Old 2:ren:New]", got)
	}
}

func TestHKSyncState(t *testing.T) {
	dir := freshStore(t)
	// Unknown slugs read as pending.
	if st, _, _ := HKSyncFor("nope"); st != HKSyncPending {
		t.Fatalf("unknown slug hk_sync = %q, want pending", st)
	}
	// A fresh switch reports pending (no HomeKit listener in this package).
	sw, err := CreateSwitch("Sync", "sync", Target{Kind: TargetAll})
	if err != nil {
		t.Fatal(err)
	}
	if sw.HKSync != HKSyncPending {
		t.Fatalf("new switch hk_sync = %q, want pending", sw.HKSync)
	}
	// Set/get round trip, with a timestamp only on synced.
	SetHKSync("sync", HKSyncSyncing, "")
	if st, _, at := HKSyncFor("sync"); st != HKSyncSyncing || at != nil {
		t.Fatalf("syncing state = %q/%v, want syncing/nil", st, at)
	}
	SetHKSync("sync", HKSyncFailed, "boom")
	if st, errMsg, _ := HKSyncFor("sync"); st != HKSyncFailed || errMsg != "boom" {
		t.Fatalf("failed state = %q/%q, want failed/boom", st, errMsg)
	}
	SetHKSync("sync", HKSyncSynced, "")
	st, _, at := HKSyncFor("sync")
	if st != HKSyncSynced || at == nil || at.IsZero() {
		t.Fatalf("synced state = %q/%v, want synced/non-zero time", st, at)
	}
	// The sync state is in-memory only: switches.json must not mention it.
	if b, _ := os.ReadFile(filepath.Join(dir, "switches.json")); strings.Contains(string(b), "hk_sync") {
		t.Fatal("switches.json must not persist hk_sync")
	}
	// Deleting the switch drops its sync row (the delete response already
	// carried the final result).
	if _, err := DeleteSwitch("sync"); err != nil {
		t.Fatal(err)
	}
	if st, _, _ := HKSyncFor("sync"); st != HKSyncPending {
		t.Fatalf("deleted slug hk_sync = %q, want pending", st)
	}
	// A store reload resets every sync state to pending.
	SetHKSync("global", HKSyncSynced, "")
	LoadSwitches()
	if st, _, _ := HKSyncFor("global"); st != HKSyncPending {
		t.Fatalf("after reload global hk_sync = %q, want pending", st)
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

// TestHomeKitHiddenRoundTrip: the v0.1.9 hide flag persists across a
// reload, keeps the aid, fires ChangeVisibility, and applies to the
// global switch too.
func TestHomeKitHiddenRoundTrip(t *testing.T) {
	freshStore(t)
	var kinds []ChangeKind
	RegisterChangeListener(func(sw Switch, kind ChangeKind, source string) {
		kinds = append(kinds, kind)
	})
	sw, err := CreateSwitch("Hide Me", "hide_me", Target{Kind: TargetAll})
	if err != nil {
		t.Fatal(err)
	}
	aid := sw.AID
	sw, err = SetHomeKitHidden("hide_me", true)
	if err != nil {
		t.Fatal(err)
	}
	if !sw.HomeKitHidden || sw.AID != aid {
		t.Fatalf("after hide: hidden=%v aid=%d, want true/%d", sw.HomeKitHidden, sw.AID, aid)
	}
	if _, err := SetHomeKitHidden("global", true); err != nil {
		t.Fatalf("global switch must be hideable: %v", err)
	}
	if _, err := SetHomeKitHidden("nope", true); err == nil {
		t.Fatal("hiding an unknown switch must fail")
	}
	// No-op toggle fires nothing.
	before := len(kinds)
	if _, err := SetHomeKitHidden("hide_me", true); err != nil {
		t.Fatal(err)
	}
	if len(kinds) != before {
		t.Fatal("no-op hide toggle notified listeners")
	}
	LoadSwitches()
	got, ok := GetSwitch("hide_me")
	if !ok || !got.HomeKitHidden || got.AID != aid {
		t.Fatalf("after reload: ok=%v hidden=%v aid=%d, want true/true/%d", ok, got.HomeKitHidden, got.AID, aid)
	}
	g, _ := GetSwitch("global")
	if !g.HomeKitHidden {
		t.Fatal("global hide did not persist across reload")
	}
	if _, err := SetHomeKitHidden("hide_me", false); err != nil {
		t.Fatal(err)
	}
	LoadSwitches()
	got, _ = GetSwitch("hide_me")
	if got.HomeKitHidden || got.AID != aid {
		t.Fatalf("after unhide+reload: hidden=%v aid=%d, want false/%d", got.HomeKitHidden, got.AID, aid)
	}
	vis := 0
	for _, k := range kinds {
		if k == ChangeVisibility {
			vis++
		}
	}
	if vis != 3 { // hide_me hide, global hide, hide_me unhide
		t.Fatalf("ChangeVisibility fired %d times, want 3 (kinds=%v)", vis, kinds)
	}
}

// TestHomeKitHiddenOldFileCompat: a switches.json written before v0.1.9
// (no homekit_hidden field anywhere) loads with every switch visible.
func TestHomeKitHiddenOldFileCompat(t *testing.T) {
	dir := t.TempDir()
	config.ConfigFile = filepath.Join(dir, "config.yml")
	changeListeners = nil
	old := `{"version":1,"next_camera_aid":11,"next_custom_aid":101,"switches":{` +
		`"global":{"name":"全局通知","type":"global","target":{"kind":"all","id":""},"enabled":true,"updated_at":"2026-12-10T00:00:00Z","aid":2},` +
		`"camera_front_door":{"name":"front_door","type":"camera","target":{"kind":"camera","id":"front_door"},"enabled":false,"updated_at":"2026-12-10T00:00:00Z","aid":10}}}`
	if err := os.WriteFile(filepath.Join(dir, "switches.json"), []byte(old), 0644); err != nil {
		t.Fatal(err)
	}
	LoadSwitches()
	for _, sw := range ListSwitches() {
		if sw.HomeKitHidden {
			t.Fatalf("switch %q from an old file reads hidden, want visible", sw.Slug)
		}
	}
}

// Legacy Chinese command sources normalise to language-neutral codes
// on read/write, so stored switches.json needs no migration.
func TestNormalizeSourceLegacy(t *testing.T) {
	cases := map[string]string{
		"控制台": "console", "场景": "scene", "定时计划": "schedule",
		"模拟 MQTT": "simulated_mqtt", "console": "console",
		"MQTT": "MQTT", "HomeKit": "HomeKit", "whatever": "API",
	}
	for in, want := range cases {
		if got := NormalizeSource(in); got != want {
			t.Errorf("NormalizeSource(%q) = %q, want %q", in, got, want)
		}
	}
	if got := normalizeStoredSource(""); got != "" {
		t.Errorf("empty stored source = %q, want empty", got)
	}
	if got := normalizeStoredSource("控制台"); got != "console" {
		t.Errorf("stored legacy source = %q, want console", got)
	}
}
