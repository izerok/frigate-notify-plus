package homekit

import (
	"testing"

	"github.com/brutella/hap"

	"github.com/izerok/frigate-notify-plus/controls"
)

// wireRunningService builds a Service whose HAP server exists and is
// marked running, but never listens (no socket, no mDNS) — the same
// pattern as buildServer, plus the service wiring Start would do.
func wireRunningService(t *testing.T, dir string) *Service {
	t.Helper()
	svc := New(dir)
	svc.enabled = true
	bridge, switches, bySlug, _, _ := buildAccessories()
	server, err := hap.NewServer(hap.NewMemStore(), bridge, switches...)
	if err != nil {
		t.Fatalf("NewServer: %v", err)
	}
	svc.server = server
	svc.running = true
	svc.accessories = bySlug
	return svc
}

// TestServiceLiveAddRemoveRename is the D1-A regression test: create,
// rename and delete of a custom switch must sync to the running HAP
// server live — no restart, no stale name — and the API-visible sync
// state must read synced at each step.
func TestServiceLiveAddRemoveRename(t *testing.T) {
	freshControls(t)
	svc := wireRunningService(t, t.TempDir())
	defer svc.Stop()

	v0 := svc.server.Version()
	sw, err := controls.CreateSwitch("Lunch", "lunch_quiet", controls.Target{Kind: controls.TargetAll})
	if err != nil {
		t.Fatal(err)
	}
	if sw.HKSync != controls.HKSyncSynced {
		t.Fatalf("create hk_sync = %q, want synced", sw.HKSync)
	}
	if got := len(svc.server.BridgedAccessories()); got != 2 {
		t.Fatalf("bridged accessories after create = %d, want 2 (global + lunch_quiet)", got)
	}
	if svc.server.Version() <= v0 {
		t.Fatal("config version did not bump after a live add (controllers would not re-fetch)")
	}

	sw, err = controls.RenameSwitch("lunch_quiet", "Lunch Quiet")
	if err != nil {
		t.Fatal(err)
	}
	if sw.HKSync != controls.HKSyncSynced {
		t.Fatalf("rename hk_sync = %q, want synced", sw.HKSync)
	}
	acc := svc.accessories["lunch_quiet"]
	if acc == nil {
		t.Fatal("renamed switch has no live accessory")
	}
	if got := acc.A.Info.Name.Value(); got != "Lunch Quiet" {
		t.Fatalf("live accessory name = %q, want Lunch Quiet", got)
	}

	sw, err = controls.DeleteSwitch("lunch_quiet")
	if err != nil {
		t.Fatal(err)
	}
	if sw.HKSync != controls.HKSyncSynced {
		t.Fatalf("delete hk_sync = %q, want synced", sw.HKSync)
	}
	if got := len(svc.server.BridgedAccessories()); got != 1 {
		t.Fatalf("bridged accessories after delete = %d, want 1 (global only)", got)
	}
	if _, ok := svc.accessories["lunch_quiet"]; ok {
		t.Fatal("deleted switch still in the service accessory map")
	}
	if st, _, _ := controls.HKSyncFor("lunch_quiet"); st != controls.HKSyncPending {
		t.Fatalf("deleted slug hk_sync = %q, want pending (row dropped)", st)
	}
}

// TestServiceLiveCameraDelete is the regression test for the reported
// bug ("camera switches cannot be deleted, the camera keeps showing in
// HomeKit"): deleting a per-camera switch must remove its accessory
// from the running bridge live, exactly like a custom switch delete.
func TestServiceLiveCameraDelete(t *testing.T) {
	freshControls(t)
	if !controls.EnsureCameraSwitch("old_cam") {
		t.Fatal("camera switch must be created on first sight")
	}
	svc := wireRunningService(t, t.TempDir())
	defer svc.Stop()
	if got := len(svc.server.BridgedAccessories()); got != 2 {
		t.Fatalf("bridged accessories before delete = %d, want 2 (global + camera_old_cam)", got)
	}
	v0 := svc.server.Version()
	sw, err := controls.DeleteSwitch("camera_old_cam")
	if err != nil {
		t.Fatalf("DeleteSwitch(camera) must succeed, got: %v", err)
	}
	if sw.HKSync != controls.HKSyncSynced {
		t.Fatalf("delete hk_sync = %q, want synced", sw.HKSync)
	}
	if got := len(svc.server.BridgedAccessories()); got != 1 {
		t.Fatalf("bridged accessories after camera delete = %d, want 1 (global only)", got)
	}
	if _, ok := svc.accessories["camera_old_cam"]; ok {
		t.Fatal("deleted camera switch still in the service accessory map")
	}
	if svc.server.Version() <= v0 {
		t.Fatal("config version did not bump after a live camera delete (controllers would not re-fetch)")
	}
}

// TestServiceLiveCameraPrune is the auto-prune counterpart: when Frigate
// stops reporting a camera, PruneCameraSwitches must remove its
// accessory from the running bridge live — no console visit, no restart.
func TestServiceLiveCameraPrune(t *testing.T) {
	freshControls(t)
	if !controls.EnsureCameraSwitch("front_door") {
		t.Fatal("front_door switch must be created on first sight")
	}
	if !controls.EnsureCameraSwitch("old_cam") {
		t.Fatal("old_cam switch must be created on first sight")
	}
	svc := wireRunningService(t, t.TempDir())
	defer svc.Stop()
	if got := len(svc.server.BridgedAccessories()); got != 3 {
		t.Fatalf("bridged accessories before prune = %d, want 3 (global + 2 cameras)", got)
	}
	pruned := controls.PruneCameraSwitches([]string{"front_door"})
	if len(pruned) != 1 || pruned[0] != "camera_old_cam" {
		t.Fatalf("pruned = %v, want [camera_old_cam]", pruned)
	}
	if got := len(svc.server.BridgedAccessories()); got != 2 {
		t.Fatalf("bridged accessories after prune = %d, want 2 (global + front_door)", got)
	}
	if _, ok := svc.accessories["camera_old_cam"]; ok {
		t.Fatal("pruned camera switch still in the service accessory map")
	}
	if _, ok := svc.accessories["camera_front_door"]; !ok {
		t.Fatal("kept camera switch lost its accessory in the prune")
	}
}

// TestServiceLiveInstantKindSwitch is the v0.1.5 spot check: a switch bound
// to the new "instant" target kind syncs to the running HAP server exactly
// like any other custom switch — the kind is a store concept, not a bridge
// concept, so the live add must just work.
func TestServiceLiveInstantKindSwitch(t *testing.T) {
	freshControls(t)
	svc := wireRunningService(t, t.TempDir())
	defer svc.Stop()

	sw, err := controls.CreateSwitch("Instant", "instant_verify", controls.Target{Kind: controls.TargetInstant})
	if err != nil {
		t.Fatal(err)
	}
	if sw.HKSync != controls.HKSyncSynced {
		t.Fatalf("instant create hk_sync = %q, want synced", sw.HKSync)
	}
	if got := len(svc.server.BridgedAccessories()); got != 2 {
		t.Fatalf("bridged accessories after instant create = %d, want 2 (global + instant_verify)", got)
	}
	if _, err := controls.DeleteSwitch("instant_verify"); err != nil {
		t.Fatal(err)
	}
}

// TestServiceSyncPendingWhenDown: with the bridge stopped, a create must
// not fail the API call — the switch is marked pending and picked up by
// the next Start.
func TestServiceSyncPendingWhenDown(t *testing.T) {
	freshControls(t)
	svc := New(t.TempDir()) // never started
	sw, err := controls.CreateSwitch("Down", "down_sw", controls.Target{Kind: controls.TargetAll})
	if err != nil {
		t.Fatal(err)
	}
	if sw.HKSync != controls.HKSyncPending {
		t.Fatalf("create with bridge down hk_sync = %q, want pending", sw.HKSync)
	}
	if st := svc.Status(); st.SyncState != "idle" || st.RestartState != "idle" {
		t.Fatalf("stopped bridge status = %+v, want sync idle / restart idle", st)
	}
}

// TestServiceStateFlipSelfHeals: flipping a switch whose accessory is
// missing from the running server (a missed sync) must add it live first
// and then push the state, instead of flagging a restart.
func TestServiceStateFlipSelfHeals(t *testing.T) {
	freshControls(t)
	svc := wireRunningService(t, t.TempDir())
	defer svc.Stop()
	sw, err := controls.CreateSwitch("Heal", "heal_sw", controls.Target{Kind: controls.TargetAll})
	if err != nil {
		t.Fatal(err)
	}
	// Simulate the missed sync: drop the accessory from the server and
	// the service map, without touching the store.
	if err := svc.server.RemoveAccessory(sw.AID); err != nil {
		t.Fatal(err)
	}
	delete(svc.accessories, sw.Slug)
	if _, err := controls.SetSwitch(sw.Slug, false, controls.SourceAPI); err != nil {
		t.Fatal(err)
	}
	if got := len(svc.server.BridgedAccessories()); got != 2 {
		t.Fatalf("bridged accessories after self-heal = %d, want 2", got)
	}
	acc := svc.accessories[sw.Slug]
	if acc == nil {
		t.Fatal("self-healed switch has no live accessory")
	}
	if got := acc.Switch.On.Value(); got != false {
		t.Fatalf("live accessory state = %v, want false after the flip", got)
	}
	if st, _, _ := controls.HKSyncFor(sw.Slug); st != controls.HKSyncSynced {
		t.Fatalf("self-healed hk_sync = %q, want synced", st)
	}
}

// TestServiceResync: a bridge that drifted from the store (missing and
// stale accessories) must come back in line, and Resync on a stopped
// bridge must fail.
func TestServiceResync(t *testing.T) {
	freshControls(t)
	svc := wireRunningService(t, t.TempDir())
	defer svc.Stop()
	if _, err := controls.CreateSwitch("Keep", "keep_sw", controls.Target{Kind: controls.TargetAll}); err != nil {
		t.Fatal(err)
	}
	// Drift the bridge: drop keep_sw from the server+map, and plant a
	// phantom accessory for a switch that does not exist in the store.
	keep, _ := controls.GetSwitch("keep_sw")
	if err := svc.server.RemoveAccessory(keep.AID); err != nil {
		t.Fatal(err)
	}
	delete(svc.accessories, "keep_sw")
	ghost := buildSwitchAccessory(controls.Switch{Slug: "ghost", Name: "Ghost", AID: 500, Enabled: true})
	if err := svc.server.AddAccessory(ghost.A); err != nil {
		t.Fatal(err)
	}
	svc.accessories["ghost"] = ghost

	if err := svc.Resync(); err != nil {
		t.Fatalf("Resync: %v", err)
	}
	if got := len(svc.server.BridgedAccessories()); got != 2 {
		t.Fatalf("bridged accessories after resync = %d, want 2 (global + keep_sw)", got)
	}
	if _, ok := svc.accessories["ghost"]; ok {
		t.Fatal("phantom accessory survived Resync")
	}
	if st, _, _ := controls.HKSyncFor("keep_sw"); st != controls.HKSyncSynced {
		t.Fatalf("resynced hk_sync = %q, want synced", st)
	}
	if st := svc.Status(); st.SyncState != "idle" {
		t.Fatalf("bridge sync_state after resync = %q, want idle", st.SyncState)
	}

	stopped := New(t.TempDir())
	if err := stopped.Resync(); err == nil {
		t.Fatal("Resync on a stopped bridge must fail")
	}
}

// TestServiceStatusSyncFields: the new status fields are present and
// consistent on a running bridge.
func TestServiceStatusSyncFields(t *testing.T) {
	freshControls(t)
	svc := wireRunningService(t, t.TempDir())
	defer svc.Stop()
	st := svc.Status()
	if st.SyncState != "idle" || st.RestartState != "idle" {
		t.Fatalf("status sync fields = %q/%q, want idle/idle", st.SyncState, st.RestartState)
	}
	if st.AccessoryCount != len(svc.accessories) || st.AccessoryCount != 1 {
		t.Fatalf("accessory_count = %d, want 1 (global)", st.AccessoryCount)
	}
}

// TestServiceLiveHideUnhideSameAID is the v0.1.9 hide regression test:
// hiding removes the accessory live, a state flip / Resync must not
// resurrect it, and unhiding re-adds it with the SAME aid (so the Home
// app tile, room and automations survive). The global switch hides too.
func TestServiceLiveHideUnhideSameAID(t *testing.T) {
	freshControls(t)
	svc := wireRunningService(t, t.TempDir())
	defer svc.Stop()

	sw, err := controls.CreateSwitch("Hide Me", "hide_me", controls.Target{Kind: controls.TargetAll})
	if err != nil {
		t.Fatal(err)
	}
	aid := sw.AID
	if got := len(svc.server.BridgedAccessories()); got != 2 {
		t.Fatalf("bridged before hide = %d, want 2", got)
	}

	sw, err = controls.SetHomeKitHidden("hide_me", true)
	if err != nil {
		t.Fatal(err)
	}
	if !sw.HomeKitHidden || sw.HKSync != controls.HKSyncHidden {
		t.Fatalf("hide response: hidden=%v hk_sync=%q, want true/hidden", sw.HomeKitHidden, sw.HKSync)
	}
	if got := len(svc.server.BridgedAccessories()); got != 1 {
		t.Fatalf("bridged after hide = %d, want 1 (global only)", got)
	}
	if _, ok := svc.accessories["hide_me"]; ok {
		t.Fatal("hidden switch still in the service accessory map")
	}
	// A fresh build (the Start path) excludes hidden switches too.
	if _, _, bySlug, _, _ := buildAccessories(); bySlug["hide_me"] != nil {
		t.Fatal("buildAccessories included a hidden switch")
	}

	// A state flip while hidden must not self-heal it back into HomeKit.
	if _, err := controls.SetSwitch("hide_me", false, controls.SourceMQTT); err != nil {
		t.Fatal(err)
	}
	if got := len(svc.server.BridgedAccessories()); got != 1 {
		t.Fatalf("bridged after hidden flip = %d, want 1 (no self-heal)", got)
	}
	// Resync must not resurrect it either.
	if err := svc.Resync(); err != nil {
		t.Fatal(err)
	}
	if got := len(svc.server.BridgedAccessories()); got != 1 {
		t.Fatalf("bridged after resync = %d, want 1 (hidden stays hidden)", got)
	}
	if st, _, _ := controls.HKSyncFor("hide_me"); st != controls.HKSyncHidden {
		t.Fatalf("hk_sync after resync = %q, want hidden", st)
	}
	// Rename while hidden: no accessory to rename, state stays hidden.
	if _, err := controls.RenameSwitch("hide_me", "Hidden Renamed"); err != nil {
		t.Fatal(err)
	}
	if st, _, _ := controls.HKSyncFor("hide_me"); st != controls.HKSyncHidden {
		t.Fatalf("hk_sync after hidden rename = %q, want hidden", st)
	}

	// Unhide: same aid, current name and state.
	sw, err = controls.SetHomeKitHidden("hide_me", false)
	if err != nil {
		t.Fatal(err)
	}
	if sw.HomeKitHidden || sw.HKSync != controls.HKSyncSynced || sw.AID != aid {
		t.Fatalf("unhide response: hidden=%v hk_sync=%q aid=%d, want false/synced/%d",
			sw.HomeKitHidden, sw.HKSync, sw.AID, aid)
	}
	if got := len(svc.server.BridgedAccessories()); got != 2 {
		t.Fatalf("bridged after unhide = %d, want 2", got)
	}
	acc := svc.accessories["hide_me"]
	if acc == nil {
		t.Fatal("unhidden switch has no live accessory")
	}
	if acc.A.Id != aid {
		t.Fatalf("unhidden accessory aid = %d, want the original %d", acc.A.Id, aid)
	}
	if got := acc.A.Info.Name.Value(); got != "Hidden Renamed" {
		t.Fatalf("unhidden accessory name = %q, want the rename made while hidden", got)
	}
	if got := acc.Switch.On.Value(); got != false {
		t.Fatalf("unhidden accessory state = %v, want false (flipped while hidden)", got)
	}

	// The global switch hides and unhides the same way (aid 2).
	if _, err := controls.SetHomeKitHidden("global", true); err != nil {
		t.Fatal(err)
	}
	if got := len(svc.server.BridgedAccessories()); got != 1 {
		t.Fatalf("bridged after hiding global = %d, want 1", got)
	}
	if _, err := controls.SetHomeKitHidden("global", false); err != nil {
		t.Fatal(err)
	}
	if acc := svc.accessories["global"]; acc == nil || acc.A.Id != 2 {
		t.Fatalf("global accessory after unhide = %+v, want aid 2", acc)
	}

	// Deleting a hidden switch works and changes no accessory count.
	if _, err := controls.SetHomeKitHidden("hide_me", true); err != nil {
		t.Fatal(err)
	}
	before := len(svc.server.BridgedAccessories())
	if _, err := controls.DeleteSwitch("hide_me"); err != nil {
		t.Fatal(err)
	}
	if got := len(svc.server.BridgedAccessories()); got != before {
		t.Fatalf("bridged after deleting hidden switch = %d, want %d", got, before)
	}
}

// TestServiceHideWhenDown: hiding while the bridge is stopped reads as
// hidden (nothing to remove; the next Start excludes it), while unhiding
// while down reads as pending (picked up by the next Start).
func TestServiceHideWhenDown(t *testing.T) {
	freshControls(t)
	_ = New(t.TempDir()) // never started
	sw, err := controls.SetHomeKitHidden("global", true)
	if err != nil {
		t.Fatal(err)
	}
	if sw.HKSync != controls.HKSyncHidden {
		t.Fatalf("hide with bridge down hk_sync = %q, want hidden", sw.HKSync)
	}
	sw, err = controls.SetHomeKitHidden("global", false)
	if err != nil {
		t.Fatal(err)
	}
	if sw.HKSync != controls.HKSyncPending {
		t.Fatalf("unhide with bridge down hk_sync = %q, want pending", sw.HKSync)
	}
}
