// Package controls owns the notification control switches: the built-in
// global switch, one switch per camera, and user-defined named switches.
// The switch store is the single source of truth for switch state — the
// console, the REST API, the MQTT transport and the HomeKit transport all
// read and write it, and it fans every change out to the transports.
//
// Persistence mirrors notifier/mute.go: one JSON file next to the config
// file (switches.json), loaded at startup, fully rewritten on every change.
// A restart restores the last state (a deliberate behaviour change from the
// old memory-only global switch, which reset to ON).
package controls

import (
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"regexp"
	"sort"
	"strings"
	"sync"
	"time"

	"github.com/rs/zerolog/log"

	"github.com/izerok/frigate-notify-plus/config"
)

// Switch types.
const (
	TypeGlobal = "global"
	TypeCamera = "camera"
	TypeCustom = "custom"
)

// Binding-target kinds for custom switches.
const (
	TargetCamera    = "camera"    // a single camera, by Frigate camera id
	TargetAll       = "all"       // all cameras (equivalent to the global switch)
	TargetChannel   = "channel"   // one notification channel profile, "provider#index"
	TargetInstant   = "instant"   // instant notifications: the sendAlert funnel
	TargetScheduled = "scheduled" // scheduled notifications: the dispatchSummary funnel
)

// Command sources recorded on each switch (last_command_source).
// Language-neutral codes: the console renders them in the UI language.
// Stored values from before this change may still hold the old Chinese
// labels; NormalizeSource maps those to the codes on read, so no
// switches.json migration is needed.
const (
	SourceMQTT      = "MQTT"
	SourceHomeKit   = "HomeKit"
	SourceConsole   = "console"
	SourceAPI       = "API"
	SourceSimulated = "simulated_mqtt"
	SourceSchedule  = "schedule"
	SourceScene     = "scene"
)

// ChangeKind tells listeners what a switch change means for the transports.
type ChangeKind int

const (
	// ChangeState is a pure ON/OFF flip: transports only republish/push.
	ChangeState ChangeKind = iota
	// ChangeStructure means the switch set itself changed (a switch was
	// created or deleted): the HomeKit bridge must be rebuilt to pick the
	// new accessory list up, and MQTT retained state must be cleaned up.
	ChangeStructure
	// ChangeRename is a name change of a switch (aid and slug unchanged).
	// HomeKit must push the new name to the accessory live, v0.1.4.
	ChangeRename
	// ChangeVisibility is a HomeKit hide/show toggle (v0.1.9): the switch
	// itself, its MQTT topics and its aid are unchanged — only its
	// presence in the HomeKit bridge changes.
	ChangeVisibility
)

// HKSyncState is the per-switch HomeKit sync state (v0.1.4, in-memory only
// — switches.json is unchanged). It is set by the HomeKit transport as
// structure/rename changes are synced live; it is never persisted, so a
// restart starts every switch at pending until the bridge rebuilds.
type HKSyncState string

const (
	// HKSyncPending: not yet synced to HomeKit (bridge down, or the
	// switch was created before the bridge started).
	HKSyncPending HKSyncState = "pending"
	// HKSyncSyncing: a live sync is in flight.
	HKSyncSyncing HKSyncState = "syncing"
	// HKSyncSynced: the switch is live in the HomeKit bridge.
	HKSyncSynced HKSyncState = "synced"
	// HKSyncFailed: the last live sync failed (hk_sync_error explains).
	HKSyncFailed HKSyncState = "failed"
	// HKSyncHidden: the switch is deliberately hidden from HomeKit
	// (v0.1.9) — no accessory exists for it in the bridge, by design.
	HKSyncHidden HKSyncState = "hidden"
)

// hkSyncRow is one in-memory HomeKit sync state.
type hkSyncRow struct {
	state    HKSyncState
	err      string
	syncedAt time.Time
}

// Target is what a custom switch controls.
type Target struct {
	Kind string `json:"kind"` // camera | all | channel
	ID   string `json:"id"`   // camera id, "" for all, "provider#index" for channel
}

// Switch is one control switch as served by the API and the console.
type Switch struct {
	Slug              string    `json:"slug"`
	Name              string    `json:"name"`
	Type              string    `json:"type"` // global | camera | custom
	Target            Target    `json:"target"`
	Enabled           bool      `json:"enabled"`
	UpdatedAt         time.Time `json:"updated_at"`
	LastCommandAt     time.Time `json:"last_command_at,omitempty"`
	LastCommandSource string    `json:"last_command_source,omitempty"`
	AID               uint64    `json:"aid"`
	// HomeKitHidden (v0.1.9): the switch has no HomeKit accessory. The
	// console and MQTT are unaffected; the aid is kept, so unhiding
	// re-adds the accessory with the same HAP identity.
	HomeKitHidden bool `json:"homekit_hidden"`
	// Schedules (v0.2.0 WS-C): timed ON/OFF rules for this switch;
	// empty means no schedule. NextTransition is the next rule
	// occurrence (computed at read time, never persisted).
	Schedules      []ScheduleRule  `json:"schedules,omitempty"`
	NextTransition *NextTransition `json:"next_transition,omitempty"`
	// HomeKit sync state (v0.1.4, in-memory only — never persisted).
	HKSync      HKSyncState `json:"hk_sync"`
	HKSyncError string      `json:"hk_sync_error,omitempty"`
	HKSyncedAt  *time.Time  `json:"hk_synced_at,omitempty"`
}

// switchRow is the persisted form of one switch (the slug is the map key).
type switchRow struct {
	Name              string    `json:"name,omitempty"`
	Type              string    `json:"type"`
	Target            Target    `json:"target"`
	Enabled           bool      `json:"enabled"`
	UpdatedAt         time.Time `json:"updated_at"`
	LastCommandAt     time.Time `json:"last_command_at,omitempty"`
	LastCommandSource string    `json:"last_command_source,omitempty"`
	AID               uint64    `json:"aid,omitempty"`
	// HomeKitHidden is optional on disk: files written before v0.1.9
	// have no such field and read as visible. No migration and no
	// Version bump (Version is written but never read).
	HomeKitHidden bool `json:"homekit_hidden,omitempty"`
	// Schedules is optional on disk: files written before v0.2.0 have
	// no such field and read as unscheduled. No migration.
	Schedules []ScheduleRule `json:"schedules,omitempty"`
}

// switchFile is the on-disk shape of switches.json. The aid counters are
// high-water marks: an aid is never reused after its switch is deleted, so
// the next aid must come from a persisted counter, not from max()+1.
type switchFile struct {
	Version       int                  `json:"version"`
	NextCameraAID uint64               `json:"next_camera_aid"`
	NextCustomAID uint64               `json:"next_custom_aid"`
	Switches      map[string]switchRow `json:"switches"`
	// Scenes (v0.2.0 WS-C) live in the same file: they reference
	// switches by slug and share the aid counter, so one atomic
	// rewrite keeps both consistent. Optional on disk; old files
	// read as no scenes.
	Scenes map[string]sceneRow `json:"scenes,omitempty"`
	// Sensors (v0.2.0 WS-C): per-camera motion-sensor opt-ins, keyed
	// by camera id. Optional on disk; old files read as no sensors.
	Sensors map[string]sensorRow `json:"sensors,omitempty"`
	// MotionResetSeconds is the sensors' auto-reset quiet period.
	// Optional; 0 reads as DefaultMotionResetSeconds.
	MotionResetSeconds int `json:"motion_reset_seconds,omitempty"`
}

// HAP accessory-id allocation (plan §3.5): bridge=1, global=2, per-camera
// 10-99, custom 100+. Aids are persisted with the switch definition and
// never recycled.
const (
	aidGlobal      = 2
	aidCameraFirst = 10
	aidCameraLast  = 99
	aidCustomFirst = 100
)

var (
	swMu sync.RWMutex
	// In-memory defaults, so the store is usable (reads as global ON) even
	// before LoadSwitches runs. LoadSwitches replaces the map with the
	// persisted contents; nothing is written to disk until it has run
	// (storeLoaded), so unit tests that never load the store cannot create
	// a switches.json next to their working directory.
	switches = map[string]switchRow{
		"global": {Name: "全局通知", Type: TypeGlobal, Target: Target{Kind: TargetAll}, Enabled: true, UpdatedAt: time.Now(), AID: aidGlobal},
	}
	storeLoaded     bool
	nextCameraAID   uint64 = aidCameraFirst
	nextCustomAID   uint64 = aidCustomFirst
	changeListeners []func(sw Switch, kind ChangeKind, source string)
	// hkMu guards hkSync. It is a separate lock from swMu and is never
	// held while swMu is taken (toSwitch reads it while swMu is held, so
	// the order is always swMu -> hkMu, never the reverse).
	hkMu   sync.RWMutex
	hkSync = map[string]hkSyncRow{}
)

var slugRe = regexp.MustCompile(`^[a-z0-9_]{1,64}$`)
var channelTargetRe = regexp.MustCompile(`^([a-z_]+)#([0-9]+)$`)

// Known notification channel provider keys (must match PROVIDER_NAMES).
var channelProviders = map[string]bool{
	"telegram": true, "discord": true, "gotify": true, "matrix": true,
	"mattermost": true, "ntfy": true, "pushover": true, "signal": true,
	"smtp": true, "webhook": true, "apprise_api": true, "bark": true,
}

// switchFilePath is switches.json next to the config file.
func switchFilePath() string {
	return filepath.Join(filepath.Dir(config.ConfigFile), "switches.json")
}

// NormalizeSource maps an arbitrary source label to one of the known
// last-command sources; anything unknown reads as API.
func NormalizeSource(source string) string {
	switch source {
	case SourceMQTT, SourceHomeKit, SourceConsole, SourceAPI, SourceSimulated, SourceSchedule, SourceScene:
		return source
	case "控制台":
		return SourceConsole
	case "模拟 MQTT":
		return SourceSimulated
	case "定时计划":
		return SourceSchedule
	case "场景":
		return SourceScene
	default:
		return SourceAPI
	}
}

// RegisterChangeListener adds a fan-out listener invoked (without holding
// the store lock) after every switch change. Transports register here:
// the MQTT layer republishes state, the HomeKit layer pushes values and
// rebuilds the bridge on structure changes.
func RegisterChangeListener(fn func(sw Switch, kind ChangeKind, source string)) {
	swMu.Lock()
	changeListeners = append(changeListeners, fn)
	swMu.Unlock()
}

func notifyListeners(sw Switch, kind ChangeKind, source string) {
	swMu.RLock()
	listeners := append([]func(Switch, ChangeKind, string){}, changeListeners...)
	swMu.RUnlock()
	for _, fn := range listeners {
		fn(sw, kind, source)
	}
}

// SetHKSync records one switch's HomeKit sync state. Called by the
// HomeKit transport as it syncs structure/rename changes live; the state
// is in-memory only and resets to pending on restart.
func SetHKSync(slug string, state HKSyncState, errMsg string) {
	hkMu.Lock()
	row := hkSyncRow{state: state, err: errMsg}
	if state == HKSyncSynced {
		now := time.Now()
		row.syncedAt = now
	}
	hkSync[slug] = row
	hkMu.Unlock()
}

// HKSyncFor returns one switch's HomeKit sync state; unknown slugs read
// as pending (nothing synced yet).
func HKSyncFor(slug string) (HKSyncState, string, *time.Time) {
	hkMu.RLock()
	defer hkMu.RUnlock()
	row, ok := hkSync[slug]
	if !ok {
		return HKSyncPending, "", nil
	}
	var at *time.Time
	if !row.syncedAt.IsZero() {
		t := row.syncedAt
		at = &t
	}
	return row.state, row.err, at
}

// deleteHKSync drops one switch's sync row (used after a delete: the
// delete response already carries the final sync result, and the row
// would otherwise linger for a slug that no longer exists).
func deleteHKSync(slug string) {
	hkMu.Lock()
	delete(hkSync, slug)
	hkMu.Unlock()
}

// refreshSync re-reads the in-memory HomeKit sync state into sw. Mutators
// call it after notifyListeners returns, because the transports update the
// sync state synchronously inside the notification, so the API response
// already carries the final sync result.
func refreshSync(sw *Switch) {
	st, errMsg, at := HKSyncFor(sw.Slug)
	sw.HKSync, sw.HKSyncError, sw.HKSyncedAt = st, errMsg, at
}

// normalizeStoredSource canonicalises a persisted last_command_source
// for display; empty (never commanded) stays empty.
func normalizeStoredSource(source string) string {
	if source == "" {
		return ""
	}
	return NormalizeSource(source)
}

func toSwitch(slug string, row switchRow) Switch {
	st, errMsg, at := HKSyncFor(slug)
	sw := Switch{
		Slug: slug, Name: row.Name, Type: row.Type, Target: row.Target,
		Enabled: row.Enabled, UpdatedAt: row.UpdatedAt,
		LastCommandAt: row.LastCommandAt, LastCommandSource: normalizeStoredSource(row.LastCommandSource),
		AID: row.AID, HomeKitHidden: row.HomeKitHidden,
		Schedules: row.Schedules,
		HKSync:    st, HKSyncError: errMsg, HKSyncedAt: at,
	}
	if len(row.Schedules) > 0 {
		if at, on, ok := nextTransition(row.Schedules, time.Now()); ok {
			sw.NextTransition = &NextTransition{At: at, On: on}
		}
	}
	return sw
}

func typeRank(t string) int {
	switch t {
	case TypeGlobal:
		return 0
	case TypeCamera:
		return 1
	default:
		return 2
	}
}

// ListSwitches returns all switches: global first, then per-camera, then
// custom, each group sorted by slug.
func ListSwitches() []Switch {
	swMu.RLock()
	defer swMu.RUnlock()
	out := make([]Switch, 0, len(switches))
	for slug, row := range switches {
		out = append(out, toSwitch(slug, row))
	}
	sort.Slice(out, func(i, j int) bool {
		if ri, rj := typeRank(out[i].Type), typeRank(out[j].Type); ri != rj {
			return ri < rj
		}
		return out[i].Slug < out[j].Slug
	})
	return out
}

// GetSwitch returns one switch by slug.
func GetSwitch(slug string) (Switch, bool) {
	swMu.RLock()
	defer swMu.RUnlock()
	row, ok := switches[slug]
	if !ok {
		return Switch{}, false
	}
	return toSwitch(slug, row), true
}

// GlobalEnabled reports whether the global switch allows notifications.
// A missing row reads as ON (the pre-v0.1.3 behaviour).
func GlobalEnabled() bool {
	swMu.RLock()
	defer swMu.RUnlock()
	if row, ok := switches["global"]; ok {
		return row.Enabled
	}
	return true
}

// CameraEnabled reports whether a camera's switch allows notifications.
// A camera with no row yet reads as ON; the row is created on first use.
func CameraEnabled(camera string) bool {
	if camera == "" {
		return true
	}
	swMu.RLock()
	defer swMu.RUnlock()
	if row, ok := switches["camera_"+camera]; ok {
		return row.Enabled
	}
	return true
}

// ChannelEnabled reports whether a channel profile may send. A custom
// switch bound to that profile (target "provider#index") disables it when
// OFF; with no such switch the profile is enabled.
func ChannelEnabled(provider string, index int) bool {
	want := fmt.Sprintf("%s#%d", provider, index)
	swMu.RLock()
	defer swMu.RUnlock()
	for _, row := range switches {
		if row.Type == TypeCustom && row.Target.Kind == TargetChannel && row.Target.ID == want {
			return row.Enabled
		}
	}
	return true
}

// InstantEnabled reports whether instant notifications may go out. A custom
// switch bound to "instant" gates the sendAlert funnel; with several such
// switches ALL must be ON (AND) — unlike ChannelEnabled's first-match-wins
// scan, the result here is order-independent. With no instant switch the
// funnel is enabled.
func InstantEnabled() bool {
	swMu.RLock()
	defer swMu.RUnlock()
	for _, row := range switches {
		if row.Type == TypeCustom && row.Target.Kind == TargetInstant && !row.Enabled {
			return false
		}
	}
	return true
}

// ScheduledEnabled is the dispatchSummary counterpart of InstantEnabled:
// custom switches bound to "scheduled" gate scheduled summaries (clock
// schedules and idle activity summaries alike); all of them must be ON.
func ScheduledEnabled() bool {
	swMu.RLock()
	defer swMu.RUnlock()
	for _, row := range switches {
		if row.Type == TypeCustom && row.Target.Kind == TargetScheduled && !row.Enabled {
			return false
		}
	}
	return true
}

// SyncGlobalStatus mirrors the persisted global switch into the legacy
// in-memory flag the event filters and status API still read.
func SyncGlobalStatus() {
	config.Internal.Status.Notifications.Enabled = GlobalEnabled()
}

// SetSwitch flips one switch, persists it, mirrors the global flag, and
// fans the change out to the transports. Unknown slugs are an error.
func SetSwitch(slug string, enabled bool, source string) (Switch, error) {
	source = NormalizeSource(source)
	now := time.Now()
	swMu.Lock()
	row, ok := switches[slug]
	if !ok {
		swMu.Unlock()
		return Switch{}, fmt.Errorf("unknown switch %q", slug)
	}
	changed := row.Enabled != enabled
	row.Enabled = enabled
	row.UpdatedAt = now
	row.LastCommandAt = now
	row.LastCommandSource = source
	switches[slug] = row
	sw := toSwitch(slug, row)
	swMu.Unlock()

	saveSwitches()
	if slug == "global" {
		SyncGlobalStatus()
	}
	if changed {
		notifyListeners(sw, ChangeState, source)
		// A state flip can self-heal a missing accessory (the HomeKit
		// listener adds it live), so the response carries the sync state
		// the flip ended in.
		refreshSync(&sw)
	}
	return sw, nil
}

// ValidateSlug checks a user-supplied slug: lowercase letters, digits and
// underscores only, and not a name the built-in switches own.
func ValidateSlug(slug string) error {
	if !slugRe.MatchString(slug) {
		return fmt.Errorf("slug must match [a-z0-9_] (1-64 chars)")
	}
	if slug == "global" || strings.HasPrefix(slug, "camera_") {
		return fmt.Errorf("slug %q is reserved for built-in switches", slug)
	}
	return nil
}

// ValidateTarget checks a custom-switch binding target.
func ValidateTarget(t Target) error {
	switch t.Kind {
	case TargetAll:
		if t.ID != "" {
			return fmt.Errorf("target \"all\" takes no id")
		}
	case TargetCamera:
		if t.ID == "" {
			return fmt.Errorf("target \"camera\" needs a camera id")
		}
		if strings.ContainsAny(t.ID, "/# ") {
			return fmt.Errorf("camera id %q is not a valid camera id", t.ID)
		}
	case TargetChannel:
		m := channelTargetRe.FindStringSubmatch(t.ID)
		if m == nil {
			return fmt.Errorf("target \"channel\" id must look like \"telegram#0\"")
		}
		if !channelProviders[m[1]] {
			return fmt.Errorf("unknown channel provider %q", m[1])
		}
	case TargetInstant, TargetScheduled:
		if t.ID != "" {
			return fmt.Errorf("target %q takes no id", t.Kind)
		}
	default:
		return fmt.Errorf("unknown target kind %q (want camera, all, channel, instant or scheduled)", t.Kind)
	}
	return nil
}

// CreateSwitch adds a user-defined switch, assigns it a never-reused aid,
// persists it and notifies the transports of a structure change.
func CreateSwitch(name, slug string, target Target) (Switch, error) {
	if strings.TrimSpace(name) == "" {
		return Switch{}, fmt.Errorf("name must not be empty")
	}
	if err := ValidateSlug(slug); err != nil {
		return Switch{}, err
	}
	if err := ValidateTarget(target); err != nil {
		return Switch{}, err
	}
	now := time.Now()
	swMu.Lock()
	if _, exists := switches[slug]; exists {
		swMu.Unlock()
		return Switch{}, fmt.Errorf("switch %q already exists", slug)
	}
	row := switchRow{
		Name: name, Type: TypeCustom, Target: target,
		Enabled: true, UpdatedAt: now, AID: nextCustomAID,
	}
	nextCustomAID++
	switches[slug] = row
	sw := toSwitch(slug, row)
	swMu.Unlock()

	saveSwitches()
	notifyListeners(sw, ChangeStructure, SourceConsole)
	refreshSync(&sw)
	return sw, nil
}

// DeleteSwitch removes a user-defined or per-camera switch. The global
// switch cannot be deleted. A deleted camera switch is re-created on the
// next sight of that camera (EnsureCameraSwitch), with a fresh aid —
// deleting a camera that Frigate still reports only hides it until its
// next event; a camera Frigate no longer reports stays deleted. The
// caller is responsible for cleaning up the switch's MQTT retained
// state; the aid is never reused.
func DeleteSwitch(slug string) (Switch, error) {
	swMu.Lock()
	row, ok := switches[slug]
	if !ok {
		swMu.Unlock()
		return Switch{}, fmt.Errorf("unknown switch %q", slug)
	}
	if row.Type == TypeGlobal {
		swMu.Unlock()
		return Switch{}, fmt.Errorf("built-in switch %q cannot be deleted", slug)
	}
	delete(switches, slug)
	sw := toSwitch(slug, row)
	// Deleting a camera switch deletes its motion sensor too: the
	// camera is gone from the console, so its sensor accessory and
	// retained MQTT state must not linger.
	var prunedSensor *MotionSensor
	if row.Type == TypeCamera {
		if sensor, ok := deleteSensorLocked(row.Target.ID); ok {
			prunedSensor = &sensor
		}
	}
	swMu.Unlock()

	saveSwitches()
	notifyListeners(sw, ChangeStructure, SourceConsole)
	if prunedSensor != nil {
		notifySensorListeners(*prunedSensor, ChangeStructure)
		deleteHKSync(SensorSyncKey(prunedSensor.Camera))
	}
	// The response carries the final sync result; the row itself is
	// dropped so a deleted slug leaves no state behind.
	refreshSync(&sw)
	deleteHKSync(slug)
	return sw, nil
}

// RenameSwitch changes a custom switch's display name. The slug never
// changes, so MQTT topics and the HomeKit accessory identity are stable.
// The rename is fanned out as a ChangeRename event (v0.1.4): HomeKit
// pushes the new name to the accessory live. iOS may still keep showing
// the old name — it caches accessory names.
func RenameSwitch(slug, name string) (Switch, error) {
	if strings.TrimSpace(name) == "" {
		return Switch{}, fmt.Errorf("name must not be empty")
	}
	now := time.Now()
	swMu.Lock()
	row, ok := switches[slug]
	if !ok {
		swMu.Unlock()
		return Switch{}, fmt.Errorf("unknown switch %q", slug)
	}
	if row.Type != TypeCustom {
		swMu.Unlock()
		return Switch{}, fmt.Errorf("built-in switch %q cannot be renamed", slug)
	}
	row.Name = name
	row.UpdatedAt = now
	switches[slug] = row
	sw := toSwitch(slug, row)
	swMu.Unlock()

	saveSwitches()
	notifyListeners(sw, ChangeRename, SourceConsole)
	refreshSync(&sw)
	return sw, nil
}

// SetHomeKitHidden toggles whether a switch appears in HomeKit (v0.1.9).
// Every switch type may be hidden, including the global switch. The
// switch, its MQTT topics and its aid are untouched: hiding removes the
// HomeKit accessory live, unhiding re-adds it with the same aid, so the
// Home app tile, room and automations survive a hide/unhide cycle. The
// console and MQTT keep controlling the switch while it is hidden.
func SetHomeKitHidden(slug string, hidden bool) (Switch, error) {
	swMu.Lock()
	row, ok := switches[slug]
	if !ok {
		swMu.Unlock()
		return Switch{}, fmt.Errorf("unknown switch %q", slug)
	}
	changed := row.HomeKitHidden != hidden
	row.HomeKitHidden = hidden
	row.UpdatedAt = time.Now()
	switches[slug] = row
	sw := toSwitch(slug, row)
	swMu.Unlock()

	saveSwitches()
	if changed {
		notifyListeners(sw, ChangeVisibility, SourceConsole)
		refreshSync(&sw)
	}
	return sw, nil
}

// EnsureCameraSwitch creates the per-camera row on first sight (default ON)
// and reports whether it was newly created (a structure change).
func EnsureCameraSwitch(camera string) bool {
	if camera == "" {
		return false
	}
	slug := "camera_" + camera
	now := time.Now()
	swMu.Lock()
	if _, ok := switches[slug]; ok {
		swMu.Unlock()
		return false
	}
	aid := nextCameraAID
	if aid > aidCameraLast {
		// More than 90 cameras: fall back to the custom range so aids
		// stay unique (still never reused).
		aid = nextCustomAID
		nextCustomAID++
	} else {
		nextCameraAID++
	}
	row := switchRow{
		Name: camera, Type: TypeCamera,
		Target:  Target{Kind: TargetCamera, ID: camera},
		Enabled: true, UpdatedAt: now, AID: aid,
	}
	switches[slug] = row
	sw := toSwitch(slug, row)
	swMu.Unlock()

	saveSwitches()
	notifyListeners(sw, ChangeStructure, SourceAPI)
	return true
}

// PruneCameraSwitches drops per-camera rows for cameras no longer in the
// known list (e.g. after a camera rename) and returns the pruned slugs.
// Their aids are never reused.
func PruneCameraSwitches(known []string) []string {
	keep := make(map[string]bool, len(known))
	for _, c := range known {
		keep["camera_"+c] = true
	}
	swMu.Lock()
	var pruned []Switch
	for slug, row := range switches {
		if row.Type == TypeCamera && !keep[slug] {
			pruned = append(pruned, toSwitch(slug, row))
			delete(switches, slug)
		}
	}
	// Sensors for cameras Frigate no longer reports prune with their
	// switches (same positively-observed list, same safety rule).
	var prunedSensors []MotionSensor
	for camera := range sensors {
		if !keep["camera_"+camera] {
			if sensor, ok := deleteSensorLocked(camera); ok {
				prunedSensors = append(prunedSensors, sensor)
			}
		}
	}
	swMu.Unlock()
	if len(pruned) == 0 && len(prunedSensors) == 0 {
		return nil
	}
	saveSwitches()
	var slugs []string
	for _, sw := range pruned {
		slugs = append(slugs, sw.Slug)
		notifyListeners(sw, ChangeStructure, SourceAPI)
	}
	for _, sensor := range prunedSensors {
		notifySensorListeners(sensor, ChangeStructure)
		deleteHKSync(SensorSyncKey(sensor.Camera))
	}
	return slugs
}

// clearHKSync drops every in-memory HomeKit sync state. A store reload
// is a restart as far as the bridge is concerned: the bridge rebuilds
// from the store and every switch starts at pending again.
func clearHKSync() {
	hkMu.Lock()
	hkSync = map[string]hkSyncRow{}
	hkMu.Unlock()
}

// LoadSwitches reads switches.json next to the config file. A missing file
// starts with the global switch ON and is written out immediately; a
// corrupt file warns and starts with defaults in memory (the file is left
// alone, so a bad edit can be fixed by hand).
func LoadSwitches() {
	data, err := os.ReadFile(switchFilePath())
	if err != nil {
		if !os.IsNotExist(err) {
			log.Warn().Err(err).Msg("Unable to read switches file, starting with defaults")
		}
		swMu.Lock()
		switches = map[string]switchRow{
			"global": {Name: "全局通知", Type: TypeGlobal, Target: Target{Kind: TargetAll}, Enabled: true, UpdatedAt: time.Now(), AID: aidGlobal},
		}
		nextCameraAID = aidCameraFirst
		nextCustomAID = aidCustomFirst
		scenes = map[string]sceneRow{}
		sensors = map[string]sensorRow{}
		motionResetSeconds = 0
		resetSensorsLocked()
		storeLoaded = true
		swMu.Unlock()
		clearHKSync()
		saveSwitches()
		SyncGlobalStatus()
		return
	}
	var file switchFile
	if err := json.Unmarshal(data, &file); err != nil {
		log.Warn().Err(err).Msg("Unable to parse switches file, starting with defaults")
		swMu.Lock()
		switches = map[string]switchRow{
			"global": {Name: "全局通知", Type: TypeGlobal, Target: Target{Kind: TargetAll}, Enabled: true, UpdatedAt: time.Now(), AID: aidGlobal},
		}
		nextCameraAID = aidCameraFirst
		nextCustomAID = aidCustomFirst
		scenes = map[string]sceneRow{}
		sensors = map[string]sensorRow{}
		motionResetSeconds = 0
		resetSensorsLocked()
		storeLoaded = true
		swMu.Unlock()
		clearHKSync()
		SyncGlobalStatus()
		return
	}
	if file.Switches == nil {
		file.Switches = map[string]switchRow{}
	}
	if _, ok := file.Switches["global"]; !ok {
		file.Switches["global"] = switchRow{Name: "全局通知", Type: TypeGlobal, Target: Target{Kind: TargetAll}, Enabled: true, UpdatedAt: time.Now(), AID: aidGlobal}
	}
	changed := false
	// Backfill display names for rows persisted without one (files
	// written before the global row carried a name).
	for slug, row := range file.Switches {
		if row.Name != "" {
			continue
		}
		if row.Type == TypeGlobal {
			row.Name = "全局通知"
		} else if row.Type == TypeCamera {
			row.Name = strings.TrimPrefix(slug, "camera_")
		}
		if row.Name != "" {
			file.Switches[slug] = row
			changed = true
		}
	}
	// Backfill aids for rows that lack one (hand-edited files).
	for slug, row := range file.Switches {
		if row.AID != 0 {
			continue
		}
		switch row.Type {
		case TypeGlobal:
			row.AID = aidGlobal
		case TypeCamera:
			row.AID = file.NextCameraAID
			if file.NextCameraAID <= aidCameraLast {
				file.NextCameraAID++
			} else {
				file.NextCameraAID = aidCustomFirst
			}
		default:
			row.AID = file.NextCustomAID
			file.NextCustomAID++
		}
		file.Switches[slug] = row
		changed = true
	}
	if file.NextCameraAID < aidCameraFirst {
		file.NextCameraAID = aidCameraFirst
	}
	if file.NextCustomAID < aidCustomFirst {
		file.NextCustomAID = aidCustomFirst
	}
	if file.Scenes == nil {
		file.Scenes = map[string]sceneRow{}
	}
	if file.Sensors == nil {
		file.Sensors = map[string]sensorRow{}
	}
	// Backfill scene aids for rows that lack one (hand-edited files);
	// scenes draw from the custom aid pool so aids never collide.
	for slug, row := range file.Scenes {
		if row.AID == 0 {
			row.AID = file.NextCustomAID
			file.NextCustomAID++
			file.Scenes[slug] = row
			changed = true
		}
	}
	for camera, row := range file.Sensors {
		if row.AID == 0 {
			row.AID = file.NextCustomAID
			file.NextCustomAID++
			file.Sensors[camera] = row
			changed = true
		}
	}
	// Legacy pre-split switches: before the instant/scheduled target
	// kinds existed, users created custom switches named
	// instant_notify / scheduled_notify bound to "all". A custom
	// "all" switch gates nothing (only the global row does), so such
	// a switch silently does nothing after upgrade — OFF no longer
	// stops anything. Warn loudly instead of migrating silently:
	// deleting and recreating it with the new kind keeps the slug
	// (and therefore the MQTT topics) but assigns a fresh aid.
	for slug, want := range map[string]string{
		"instant_notify":   TargetInstant,
		"scheduled_notify": TargetScheduled,
	} {
		if row, ok := file.Switches[slug]; ok && row.Type == TypeCustom && row.Target.Kind != want {
			log.Warn().
				Str("switch", slug).
				Str("target_kind", row.Target.Kind).
				Msgf("Switch %q is bound to %q, which gates nothing; delete and recreate it with target kind %q (same slug keeps its MQTT topics) for it to take effect", slug, row.Target.Kind, want)
		}
	}
	swMu.Lock()
	switches = file.Switches
	scenes = file.Scenes
	sensors = file.Sensors
	motionResetSeconds = file.MotionResetSeconds
	resetSensorsLocked()
	nextCameraAID = file.NextCameraAID
	nextCustomAID = file.NextCustomAID
	storeLoaded = true
	swMu.Unlock()
	clearHKSync()
	if changed {
		saveSwitches()
	}
	SyncGlobalStatus()
}

// OnPersist, when set, runs after every successful switch-store write.
// main wires it to the debounced state backup; nil in tests.
var OnPersist func()

// saveSwitches persists the current switches best-effort; failures only warn.
// It is a no-op until LoadSwitches has run, so in-memory-only use (unit
// tests, or a process that never loads the store) cannot create a file.
func saveSwitches() {
	swMu.RLock()
	if !storeLoaded {
		swMu.RUnlock()
		return
	}
	file := switchFile{
		Version: 1, NextCameraAID: nextCameraAID, NextCustomAID: nextCustomAID,
		Switches: make(map[string]switchRow, len(switches)),
	}
	for slug, row := range switches {
		file.Switches[slug] = row
	}
	if len(scenes) > 0 {
		file.Scenes = make(map[string]sceneRow, len(scenes))
		for slug, row := range scenes {
			file.Scenes[slug] = row
		}
	}
	if len(sensors) > 0 {
		file.Sensors = make(map[string]sensorRow, len(sensors))
		for camera, row := range sensors {
			file.Sensors[camera] = row
		}
	}
	file.MotionResetSeconds = motionResetSeconds
	swMu.RUnlock()
	data, err := json.Marshal(file)
	if err != nil {
		log.Warn().Err(err).Msg("Unable to encode switches")
		return
	}
	if err := os.WriteFile(switchFilePath(), data, 0644); err != nil {
		log.Warn().Err(err).Msg("Unable to save switches")
		return
	}
	if OnPersist != nil {
		OnPersist()
	}
}
