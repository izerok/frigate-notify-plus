// Package homekit embeds a native HomeKit (HAP) bridge so an iPhone can
// pair directly and toggle the control switches from the Home app — no
// Home Assistant, no HomeKit Bridge plugin, no hub required for local
// control (a home hub is still needed for remote access and automations).
//
// The bridge is brutella/hap pinned to v0.0.35 (commit bc03ca6), one bridge
// ("Frigate Notify") plus one Switch accessory per control switch, served
// on :51826. Pairing state lives in <data-dir>/homekit (hap FsStore) plus
// identity.json (PIN + SetupId) in the same directory.
//
// v0.1.4: the app pins the izerok/hap fork instead (replace directive in
// go.mod), which adds public AddAccessory/RemoveAccessory/
// UpdateAccessoryName so switch changes sync live without a restart.
//
// Constraints the implementation must respect (all verified against the
// pinned library, see the v0.1.3 plan §3):
//   - The library has no dynamic add/remove API upstream, so the app pins
//     the izerok/hap fork (v0.1.4, D2-1), which adds public AddAccessory /
//     RemoveAccessory / UpdateAccessoryName. Create/delete/rename sync
//     live without restarting the HAP server (pairing is unaffected);
//     Restart() remains as the manual fallback.
//   - Accessory ids are pre-assigned from the persisted switch aids
//     (bridge=1, global=2, camera=10-99, custom=100+), so an accessory
//     keeps its HAP identity across restarts.
//   - Accessories are rebuilt FRESH from the switch store on every start.
//     Reusing an accessory object across NewServer calls trips a bug in
//     the upstream library (its TestConfigHash fails the same way): a
//     service added after the first NewServer call collides on iid 1.
//     The fork fixes the iid allocator, but the fresh-rebuild rule stays.
//   - SetValue does not fire OnValueRemoteUpdate, so pushing a state from
//     the console/MQTT cannot echo-loop back into the store.
package homekit

import (
	"context"
	"crypto/rand"
	"encoding/json"
	"errors"
	"fmt"
	"math/big"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"sync"

	"github.com/brutella/hap"
	"github.com/brutella/hap/accessory"
	"github.com/rs/zerolog/log"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/controls"
)

// Port is the HAP listen port. :51826 is the conventional alternate HAP
// port (the default 51826 is used by most bridges; the service binds all
// interfaces so the iPhone can reach it on the LAN).
const Port = 51826

// BridgeName is the name the bridge advertises in the Home app.
const BridgeName = "Frigate Notify"

// StoreDir is the homekit state directory under the data dir.
func StoreDir(dataDir string) string { return filepath.Join(dataDir, "homekit") }

func identityPath(dataDir string) string { return filepath.Join(StoreDir(dataDir), "identity.json") }

// identity is the pairing identity: the setup code shown in the console
// and the SetupId baked into the X-HM:// URI. Generated once on first run
// and persisted; never ship a default PIN.
type identity struct {
	PIN     string `json:"pin"`      // 8 digits, stored without dashes
	SetupID string `json:"setup_id"` // 4 chars from 0-9A-Z
}

// BridgeStatus is the GET /api/v1/controls/homekit response. Named
// BridgeStatus (not Status) so huma's OpenAPI schema registry does not
// collide with models.Status.
type BridgeStatus struct {
	HomekitEnabled  bool   `json:"homekit_enabled"`
	ServerRunning   bool   `json:"server_running"`
	RestartRequired bool   `json:"restart_required"`
	Port            int    `json:"port"`
	BridgeName      string `json:"bridge_name"`
	Paired          bool   `json:"paired"`
	PairedCount     int    `json:"paired_count"`
	AccessoryCount  int    `json:"accessory_count"`
	SetupURI        string `json:"setup_uri"`
	SetupCode       string `json:"setup_code"`
	StorePath       string `json:"store_path"`
	LastError       string `json:"last_error,omitempty"`
	// v0.1.4: live-sync state. SyncState is idle | syncing | error for the
	// bridge as a whole; SyncError is the last sync failure, if any.
	// RestartState is idle normally and restarting while a manual
	// Restart() is in flight (kept for the console's live status chip).
	SyncState    string `json:"sync_state"`
	SyncError    string `json:"sync_error,omitempty"`
	RestartState string `json:"restart_state"`
}

// Service owns the embedded HAP server.
type Service struct {
	mu sync.Mutex

	dataDir string
	store   hap.Store
	id      identity

	enabled          bool
	server           *hap.Server
	cancel           context.CancelFunc
	running          bool
	restartRequired  bool
	restartPending   bool
	lastErr          error
	accessories      map[string]*accessory.Switch // switch slug -> live accessory
	sceneAccessories map[string]*accessory.Switch // scene slug -> live accessory (v0.2.0 WS-C)
	// sensorAccessories: camera -> live motion-sensor accessory
	// (v0.2.0 WS-C).
	sensorAccessories map[string]*accessory.MotionSensor
	// syncState/syncErr are the bridge-level live-sync state (v0.1.4):
	// idle | syncing | error, plus the last sync failure.
	syncState string
	syncErr   string
}

// New creates the service for a data directory. It loads (or generates and
// persists) the pairing identity and registers the switch-store listener,
// but does not start the server — call Start after the config is loaded.
func New(dataDir string) *Service {
	s := &Service{
		dataDir:           dataDir,
		accessories:       map[string]*accessory.Switch{},
		sceneAccessories:  map[string]*accessory.Switch{},
		sensorAccessories: map[string]*accessory.MotionSensor{},
	}
	s.store = hap.NewFsStore(StoreDir(dataDir))
	s.id = loadOrGenerateIdentity(identityPath(dataDir))
	controls.RegisterChangeListener(s.onSwitchChanged)
	controls.RegisterSceneListener(s.onSceneChanged)
	controls.RegisterSensorListener(s.onSensorChanged)
	return s
}

// SetEnabled (re)starts or stops the server to match the config. Called on
// every config load/reload; a no-op when nothing changed.
func (s *Service) SetEnabled(enabled bool) {
	s.mu.Lock()
	changed := s.enabled != enabled
	s.enabled = enabled
	s.mu.Unlock()
	if !changed {
		return
	}
	if enabled {
		if err := s.Start(); err != nil {
			log.Error().Err(err).Msg("Unable to start HomeKit bridge")
		}
	} else {
		s.Stop()
	}
}

// Start builds the bridge and all switch accessories fresh from the switch
// store and starts listening on :51826. A no-op when already running.
func (s *Service) Start() error {
	s.mu.Lock()
	if s.running {
		s.mu.Unlock()
		return nil
	}
	if !s.enabled {
		s.mu.Unlock()
		return nil
	}
	bridge, switches, bySlug, sceneBySlug, sensorByCamera := buildAccessories()
	server, err := hap.NewServer(s.store, bridge, switches...)
	if err != nil {
		s.lastErr = err
		s.mu.Unlock()
		return err
	}
	server.Pin = s.id.PIN
	server.SetupId = s.id.SetupID
	server.Addr = fmt.Sprintf(":%d", Port)
	ctx, cancel := context.WithCancel(context.Background())
	s.server = server
	s.cancel = cancel
	s.accessories = bySlug
	s.sceneAccessories = sceneBySlug
	s.sensorAccessories = sensorByCamera
	s.restartRequired = false
	s.mu.Unlock()

	go func() {
		// http.ErrServerClosed is the normal stop path (context cancel
		// closes the listener); only genuine errors are recorded.
		if err := server.ListenAndServe(ctx); err != nil && err != context.Canceled && !errors.Is(err, http.ErrServerClosed) {
			s.mu.Lock()
			s.lastErr = err
			s.running = false
			s.mu.Unlock()
			log.Error().Err(err).Msg("HomeKit bridge stopped with error")
		}
	}()

	s.mu.Lock()
	s.running = true
	s.lastErr = nil
	s.mu.Unlock()
	// A fresh build from the store is synced by definition.
	markAllSync(controls.HKSyncSynced, "")
	log.Info().Msgf("HomeKit bridge listening on :%d (%d switches)", Port, len(switches))
	return nil
}

// Stop shuts the HAP server down. Pairing state is untouched, so the next
// Start re-pairs nothing.
func (s *Service) Stop() {
	s.mu.Lock()
	if !s.running {
		s.mu.Unlock()
		return
	}
	cancel := s.cancel
	s.cancel = nil
	s.server = nil
	s.accessories = map[string]*accessory.Switch{}
	s.sceneAccessories = map[string]*accessory.Switch{}
	s.sensorAccessories = map[string]*accessory.MotionSensor{}
	s.running = false
	s.mu.Unlock()
	if cancel != nil {
		cancel()
	}
	// Nothing is in the bridge any more; the next Start rebuilds and
	// marks everything synced again.
	markAllSync(controls.HKSyncPending, "")
	log.Info().Msg("HomeKit bridge stopped")
}

// Restart stops the HAP server and starts it again with accessories rebuilt
// fresh from the switch store. Pairing is unaffected. Only the HAP layer
// restarts — the app, the API server and the MQTT client keep running.
func (s *Service) Restart() error {
	s.mu.Lock()
	if s.restartPending {
		s.mu.Unlock()
		return nil
	}
	s.restartPending = true
	wasRunning := s.running
	s.mu.Unlock()

	s.Stop()
	s.mu.Lock()
	s.restartPending = false
	s.mu.Unlock()
	if wasRunning {
		return s.Start()
	}
	return nil
}

// Status snapshots the bridge state for the API/console.
func (s *Service) Status() BridgeStatus {
	s.mu.Lock()
	defer s.mu.Unlock()
	st := BridgeStatus{
		HomekitEnabled:  s.enabled,
		ServerRunning:   s.running,
		RestartRequired: s.restartRequired,
		Port:            Port,
		BridgeName:      BridgeName,
		SetupURI:        SetupURI(s.id.SetupID, s.id.PIN),
		SetupCode:       FormatPIN(s.id.PIN),
		StorePath:       StoreDir(s.dataDir),
		AccessoryCount:  len(s.accessories) + len(s.sceneAccessories) + len(s.sensorAccessories),
		SyncState:       s.syncState,
		SyncError:       s.syncErr,
		RestartState:    "idle",
	}
	if s.syncState == "" {
		st.SyncState = "idle"
	}
	if s.restartPending {
		st.RestartState = "restarting"
	}
	if s.server != nil {
		st.Paired = s.server.IsPaired()
	}
	if s.lastErr != nil {
		st.LastError = s.lastErr.Error()
	}
	// Count pairings from the store (works whether or not the server is
	// currently running).
	if keys, err := s.store.KeysWithSuffix(".pairing"); err == nil {
		st.PairedCount = len(keys)
		if st.PairedCount > 0 {
			st.Paired = true
		}
	}
	return st
}

// ForgetPairings deletes every pairing and restarts the bridge. The iPhone
// must pair again; the bridge identity (PIN/SetupId) is unchanged.
func (s *Service) ForgetPairings() error {
	s.mu.Lock()
	keys, err := s.store.KeysWithSuffix(".pairing")
	if err != nil {
		s.mu.Unlock()
		return err
	}
	for _, k := range keys {
		if err := s.store.Delete(k); err != nil {
			s.mu.Unlock()
			return err
		}
	}
	wasRunning := s.running
	s.mu.Unlock()
	log.Info().Msgf("HomeKit: forgot %d pairing(s)", len(keys))
	if wasRunning {
		return s.Restart()
	}
	return nil
}

// ResetIdentity deletes the bridge identity (uuid/keypair), all pairings
// and the PIN/SetupId, generates a fresh identity and restarts. The bridge
// appears as a brand-new accessory: every iPhone must pair again with the
// new setup code.
func (s *Service) ResetIdentity() error {
	s.Stop()
	s.mu.Lock()
	for _, key := range []string{"uuid", "keypair", "version", "confighash"} {
		_ = s.store.Delete(key)
	}
	if keys, err := s.store.KeysWithSuffix(".pairing"); err == nil {
		for _, k := range keys {
			_ = s.store.Delete(k)
		}
	}
	s.id = generateIdentity()
	if err := os.WriteFile(identityPath(s.dataDir), mustJSON(s.id), 0644); err != nil {
		s.mu.Unlock()
		return err
	}
	s.mu.Unlock()
	log.Info().Msg("HomeKit: identity reset, new setup code generated")
	return s.Start()
}

// onSwitchChanged fans store changes into the running bridge, live and
// synchronously (v0.1.4, D1-A): the API response already carries the sync
// result. A state flip pushes the value to the accessory (SetValue does
// not fire the remote callback, so there is no echo loop). A structure
// change (create/delete) adds or removes the accessory through the fork's
// public API without restarting the HAP server. A rename pushes the new
// name live. When the server is not running the switch is marked pending
// and picked up by the next Start, which rebuilds from the store.
func (s *Service) onSwitchChanged(sw controls.Switch, kind controls.ChangeKind, source string) {
	s.onSwitchChangedInner(sw, kind, source)
	if kind == controls.ChangeState {
		// A member flip can change a scene's reflective state.
		s.refreshSceneStates()
	}
}

func (s *Service) onSwitchChangedInner(sw controls.Switch, kind controls.ChangeKind, source string) {
	switch kind {
	case controls.ChangeState:
		if sw.HomeKitHidden {
			// A hidden switch has no accessory by design: a flip must
			// never self-heal it back into HomeKit. If drift left an
			// accessory behind, reconcile it away; otherwise the flip
			// is console/MQTT-only and there is nothing to push.
			s.mu.Lock()
			_, known := s.accessories[sw.Slug]
			s.mu.Unlock()
			if known {
				s.syncStructure(sw)
			}
			return
		}
		s.mu.Lock()
		acc, known := s.accessories[sw.Slug]
		running := s.running
		s.mu.Unlock()
		if known {
			acc.Switch.On.SetValue(sw.Enabled)
			return
		}
		if !running {
			// The server is down and has no accessory for this switch.
			// Flag it instead of dropping the state silently; the next
			// Start rebuilds from the store.
			s.mu.Lock()
			s.restartRequired = true
			s.mu.Unlock()
			return
		}
		// The running server has no accessory for this switch (a create
		// raced ahead of its sync, or the last sync failed). Add it live
		// first, then push the state.
		s.syncStructure(sw)
		s.mu.Lock()
		acc, known = s.accessories[sw.Slug]
		s.mu.Unlock()
		if known {
			acc.Switch.On.SetValue(sw.Enabled)
		}
	case controls.ChangeStructure, controls.ChangeVisibility:
		s.syncStructure(sw)
	case controls.ChangeRename:
		s.syncRename(sw)
	}
}

// onSceneChanged syncs scene structure live, mirroring switches:
// create/update/hide/show add or remove the accessory, rename pushes
// the new name. Reflective state is pushed by refreshSceneStates after
// every switch flip and after structure syncs here.
func (s *Service) onSceneChanged(sc controls.Scene, kind controls.ChangeKind, source string) {
	switch kind {
	case controls.ChangeStructure, controls.ChangeVisibility:
		s.syncSceneStructure(sc)
	case controls.ChangeRename:
		s.syncSceneRename(sc)
		// A rename can ride along with an actions edit, which can
		// change the reflective state.
		s.refreshSceneStates()
	}
}

// onSensorChanged syncs motion sensors live, mirroring switches:
// motion flips push the value, enable/disable/delete/hide/show add or
// remove the accessory. When the bridge is down the sensor is marked
// pending (or hidden) and the next Start rebuilds from the store.
func (s *Service) onSensorChanged(sensor controls.MotionSensor, kind controls.ChangeKind) {
	switch kind {
	case controls.ChangeState:
		s.mu.Lock()
		acc, known := s.sensorAccessories[sensor.Camera]
		s.mu.Unlock()
		if known {
			acc.MotionSensor.MotionDetected.SetValue(sensor.Motion)
		}
	case controls.ChangeStructure, controls.ChangeVisibility:
		s.syncSensorStructure(sensor)
	}
}

// syncSensorStructure adds or removes one sensor accessory live. The
// store decides: enabled and visible means add, anything else remove.
func (s *Service) syncSensorStructure(sensor controls.MotionSensor) {
	s.mu.Lock()
	running := s.running
	server := s.server
	s.mu.Unlock()
	cur, _ := controls.GetSensor(sensor.Camera)
	present := cur.Enabled && !cur.HomeKitHidden
	if !running || server == nil {
		if cur.Enabled && cur.HomeKitHidden {
			controls.SetHKSync(controls.SensorSyncKey(sensor.Camera), controls.HKSyncHidden, "")
		} else if cur.Enabled {
			controls.SetHKSync(controls.SensorSyncKey(sensor.Camera), controls.HKSyncPending, "")
		}
		return
	}
	s.setBridgeSync("syncing", "")
	var err error
	if present {
		err = s.addLiveSensorAccessory(cur, server)
	} else {
		err = s.removeLiveSensorAccessory(sensor, server)
	}
	if err != nil {
		controls.SetHKSync(controls.SensorSyncKey(sensor.Camera), controls.HKSyncFailed, err.Error())
		s.setBridgeSync("error", err.Error())
		log.Error().Err(err).Str("camera", sensor.Camera).Msg("HomeKit sensor structure sync failed")
		return
	}
	if cur.Enabled && cur.HomeKitHidden {
		controls.SetHKSync(controls.SensorSyncKey(sensor.Camera), controls.HKSyncHidden, "")
	} else if cur.Enabled {
		controls.SetHKSync(controls.SensorSyncKey(sensor.Camera), controls.HKSyncSynced, "")
	}
	s.setBridgeSync("idle", "")
}

func (s *Service) addLiveSensorAccessory(sensor controls.MotionSensor, server *hap.Server) error {
	if !sensor.Enabled || sensor.HomeKitHidden {
		return nil
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if _, ok := s.sensorAccessories[sensor.Camera]; ok {
		return nil
	}
	acc := buildSensorAccessory(sensor)
	if err := server.AddAccessory(acc.A); err != nil {
		return err
	}
	s.sensorAccessories[sensor.Camera] = acc
	return nil
}

func (s *Service) removeLiveSensorAccessory(sensor controls.MotionSensor, server *hap.Server) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	acc, ok := s.sensorAccessories[sensor.Camera]
	if !ok {
		return nil
	}
	if err := server.RemoveAccessory(acc.A.Id); err != nil {
		return err
	}
	delete(s.sensorAccessories, sensor.Camera)
	return nil
}

// refreshSceneStates pushes every live scene accessory's reflective
// state (ON exactly when all scene actions match). SetValue does not
// fire the remote callback, so there is no echo loop.
func (s *Service) refreshSceneStates() {
	s.mu.Lock()
	accs := make(map[string]*accessory.Switch, len(s.sceneAccessories))
	for slug, acc := range s.sceneAccessories {
		accs[slug] = acc
	}
	s.mu.Unlock()
	if len(accs) == 0 {
		return
	}
	for _, sc := range controls.ListScenes() {
		if acc, ok := accs[sc.Slug]; ok {
			acc.Switch.On.SetValue(sc.Active)
		}
	}
}

// syncSceneStructure adds or removes one scene accessory live. The
// store decides the direction: present and visible means add, absent
// or hidden means remove. Failures surface in the bridge sync state.
func (s *Service) syncSceneStructure(sc controls.Scene) {
	s.mu.Lock()
	running := s.running
	server := s.server
	s.mu.Unlock()
	cur, exists := controls.GetScene(sc.Slug)
	if !running || server == nil {
		return // next Start rebuilds from the store
	}
	s.setBridgeSync("syncing", "")
	var err error
	if exists && !cur.HomeKitHidden {
		err = s.addLiveSceneAccessory(cur, server)
	} else {
		err = s.removeLiveSceneAccessory(sc, server)
	}
	if err != nil {
		s.setBridgeSync("error", err.Error())
		log.Error().Err(err).Str("scene", sc.Slug).Msg("HomeKit scene structure sync failed")
		return
	}
	s.setBridgeSync("idle", "")
	s.refreshSceneStates()
}

func (s *Service) syncSceneRename(sc controls.Scene) {
	if sc.HomeKitHidden {
		return
	}
	s.mu.Lock()
	running := s.running
	server := s.server
	s.mu.Unlock()
	if !running || server == nil {
		return
	}
	s.setBridgeSync("syncing", "")
	if err := server.UpdateAccessoryName(sc.AID, sc.Name); err != nil {
		s.setBridgeSync("error", err.Error())
		log.Error().Err(err).Str("scene", sc.Slug).Msg("HomeKit scene rename sync failed")
		return
	}
	s.setBridgeSync("idle", "")
}

func (s *Service) addLiveSceneAccessory(sc controls.Scene, server *hap.Server) error {
	if sc.HomeKitHidden {
		return nil
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if _, ok := s.sceneAccessories[sc.Slug]; ok {
		return nil
	}
	acc := buildSceneAccessory(sc)
	if err := server.AddAccessory(acc.A); err != nil {
		return err
	}
	s.sceneAccessories[sc.Slug] = acc
	return nil
}

func (s *Service) removeLiveSceneAccessory(sc controls.Scene, server *hap.Server) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if _, ok := s.sceneAccessories[sc.Slug]; !ok {
		return nil
	}
	if err := server.RemoveAccessory(sc.AID); err != nil {
		return err
	}
	delete(s.sceneAccessories, sc.Slug)
	return nil
}

// setBridgeSync records the bridge-level sync state (guarded by s.mu).
func (s *Service) setBridgeSync(state, errMsg string) {
	s.mu.Lock()
	s.syncState = state
	s.syncErr = errMsg
	s.mu.Unlock()
}

// markAllSync sets the same HomeKit sync state on every switch in the
// store (called after Start/Stop, when the whole bridge is rebuilt or
// torn down).
func markAllSync(state controls.HKSyncState, errMsg string) {
	for _, sw := range controls.ListSwitches() {
		if sw.HomeKitHidden {
			// Hidden switches are absent from the bridge by design,
			// whether it just rebuilt or just stopped.
			controls.SetHKSync(sw.Slug, controls.HKSyncHidden, "")
			continue
		}
		controls.SetHKSync(sw.Slug, state, errMsg)
	}
	for _, sensor := range controls.ListSensors() {
		if !sensor.Enabled {
			continue
		}
		if sensor.HomeKitHidden {
			controls.SetHKSync(controls.SensorSyncKey(sensor.Camera), controls.HKSyncHidden, "")
			continue
		}
		controls.SetHKSync(controls.SensorSyncKey(sensor.Camera), state, errMsg)
	}
}

// syncStructure adds or removes one accessory live, without restarting
// the HAP server. The store decides the direction: present and visible
// means add, absent or hidden from HomeKit (v0.1.9) means remove. The per-switch
// sync state records the outcome; a failure leaves the row at failed with
// the error, and the console's retry button can re-run it via Resync.
func (s *Service) syncStructure(sw controls.Switch) {
	s.mu.Lock()
	running := s.running
	server := s.server
	s.mu.Unlock()
	cur, exists := controls.GetSwitch(sw.Slug)
	hidden := exists && cur.HomeKitHidden
	if !running || server == nil {
		// Hiding while the bridge is down needs no bridge work — the
		// switch is absent by design and the next Start excludes it.
		// Everything else waits for the next Start rebuild.
		if hidden {
			controls.SetHKSync(sw.Slug, controls.HKSyncHidden, "")
		} else {
			controls.SetHKSync(sw.Slug, controls.HKSyncPending, "")
		}
		return
	}
	s.setBridgeSync("syncing", "")
	controls.SetHKSync(sw.Slug, controls.HKSyncSyncing, "")
	var err error
	if exists && !hidden {
		// Add from the fresh store row (current name/state/aid), so an
		// unhide re-adds the accessory with the same aid it had before
		// it was hidden.
		err = s.addLiveAccessory(cur, server)
	} else {
		err = s.removeLiveAccessory(sw, server)
	}
	if err != nil {
		controls.SetHKSync(sw.Slug, controls.HKSyncFailed, err.Error())
		s.setBridgeSync("error", err.Error())
		log.Error().Err(err).Str("switch", sw.Slug).Msg("HomeKit structure sync failed")
		return
	}
	if hidden {
		controls.SetHKSync(sw.Slug, controls.HKSyncHidden, "")
	} else {
		controls.SetHKSync(sw.Slug, controls.HKSyncSynced, "")
	}
	s.setBridgeSync("idle", "")
}

// syncRename pushes a new accessory name live. The fork's
// UpdateAccessoryName always bumps the config version, because the
// config hash strips characteristic values and a rename would otherwise
// never change it.
func (s *Service) syncRename(sw controls.Switch) {
	if sw.HomeKitHidden {
		// No accessory to rename; the new name is picked up when the
		// switch is unhidden and its accessory is rebuilt fresh.
		controls.SetHKSync(sw.Slug, controls.HKSyncHidden, "")
		return
	}
	s.mu.Lock()
	running := s.running
	server := s.server
	s.mu.Unlock()
	if !running || server == nil {
		controls.SetHKSync(sw.Slug, controls.HKSyncPending, "")
		return
	}
	s.setBridgeSync("syncing", "")
	controls.SetHKSync(sw.Slug, controls.HKSyncSyncing, "")
	if err := server.UpdateAccessoryName(sw.AID, sw.Name); err != nil {
		controls.SetHKSync(sw.Slug, controls.HKSyncFailed, err.Error())
		s.setBridgeSync("error", err.Error())
		log.Error().Err(err).Str("switch", sw.Slug).Msg("HomeKit rename sync failed")
		return
	}
	controls.SetHKSync(sw.Slug, controls.HKSyncSynced, "")
	s.setBridgeSync("idle", "")
}

// addLiveAccessory registers one fresh accessory on the running server.
// The whole check-add-record is done under s.mu so a concurrent state
// flip cannot add the same accessory twice. Already present is a no-op.
func (s *Service) addLiveAccessory(sw controls.Switch, server *hap.Server) error {
	if sw.HomeKitHidden {
		// Defence in depth: a hidden switch must never gain an
		// accessory, whichever path asks for one.
		return nil
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if _, ok := s.accessories[sw.Slug]; ok {
		return nil
	}
	acc := buildSwitchAccessory(sw)
	if err := server.AddAccessory(acc.A); err != nil {
		return err
	}
	s.accessories[sw.Slug] = acc
	return nil
}

// removeLiveAccessory unregisters one accessory from the running server.
// Already gone is a no-op.
func (s *Service) removeLiveAccessory(sw controls.Switch, server *hap.Server) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if _, ok := s.accessories[sw.Slug]; !ok {
		return nil
	}
	if err := server.RemoveAccessory(sw.AID); err != nil {
		return err
	}
	delete(s.accessories, sw.Slug)
	return nil
}

// Resync reconciles the running bridge with the switch store: missing
// accessories are added live, stale ones removed, current states
// re-pushed, and the config version bumped so controllers re-fetch the
// list. It is the self-service recovery for a failed sync (the console's
// "重新同步 HomeKit" button). It returns an error only when the bridge is
// not running; a per-row failure is recorded in that switch's sync state
// and in the bridge sync state instead of failing the whole call.
func (s *Service) Resync() error {
	s.mu.Lock()
	if !s.running || s.server == nil {
		s.mu.Unlock()
		return errors.New("HomeKit bridge is not running")
	}
	server := s.server
	s.mu.Unlock()
	s.setBridgeSync("syncing", "")
	var firstErr error
	for _, sw := range controls.ListSwitches() {
		s.mu.Lock()
		_, known := s.accessories[sw.Slug]
		s.mu.Unlock()
		if sw.HomeKitHidden {
			// Resync must never resurrect a hidden switch; if drift
			// left its accessory behind, remove it.
			if known {
				if err := s.removeLiveAccessory(sw, server); err != nil && firstErr == nil {
					firstErr = err
				}
			}
			controls.SetHKSync(sw.Slug, controls.HKSyncHidden, "")
			continue
		}
		if !known {
			if err := s.addLiveAccessory(sw, server); err != nil {
				controls.SetHKSync(sw.Slug, controls.HKSyncFailed, err.Error())
				if firstErr == nil {
					firstErr = err
				}
				continue
			}
			controls.SetHKSync(sw.Slug, controls.HKSyncSynced, "")
		}
		s.mu.Lock()
		acc, ok := s.accessories[sw.Slug]
		s.mu.Unlock()
		if ok {
			acc.Switch.On.SetValue(sw.Enabled)
		}
	}
	// Scenes: add missing, remove hidden/gone, re-push reflective state.
	for _, sc := range controls.ListScenes() {
		s.mu.Lock()
		_, known := s.sceneAccessories[sc.Slug]
		s.mu.Unlock()
		if sc.HomeKitHidden {
			if known {
				if err := s.removeLiveSceneAccessory(sc, server); err != nil && firstErr == nil {
					firstErr = err
				}
			}
			continue
		}
		if !known {
			if err := s.addLiveSceneAccessory(sc, server); err != nil && firstErr == nil {
				firstErr = err
			}
		}
	}
	s.mu.Lock()
	staleScenes := []controls.Scene{}
	for slug, acc := range s.sceneAccessories {
		if cur, ok := controls.GetScene(slug); !ok || cur.HomeKitHidden {
			staleScenes = append(staleScenes, controls.Scene{Slug: slug, AID: acc.A.Id})
		}
	}
	s.mu.Unlock()
	for _, sc := range staleScenes {
		if err := s.removeLiveSceneAccessory(sc, server); err != nil && firstErr == nil {
			firstErr = err
		}
	}
	s.refreshSceneStates()
	// Sensors: add missing, remove disabled/hidden/gone, re-push motion.
	for _, sensor := range controls.ListSensors() {
		s.mu.Lock()
		acc, known := s.sensorAccessories[sensor.Camera]
		s.mu.Unlock()
		if !sensor.Enabled || sensor.HomeKitHidden {
			if known {
				if err := s.removeLiveSensorAccessory(sensor, server); err != nil && firstErr == nil {
					firstErr = err
				}
			}
			if sensor.Enabled && sensor.HomeKitHidden {
				controls.SetHKSync(controls.SensorSyncKey(sensor.Camera), controls.HKSyncHidden, "")
			}
			continue
		}
		if !known {
			if err := s.addLiveSensorAccessory(sensor, server); err != nil {
				controls.SetHKSync(controls.SensorSyncKey(sensor.Camera), controls.HKSyncFailed, err.Error())
				if firstErr == nil {
					firstErr = err
				}
				continue
			}
			controls.SetHKSync(controls.SensorSyncKey(sensor.Camera), controls.HKSyncSynced, "")
			s.mu.Lock()
			acc = s.sensorAccessories[sensor.Camera]
			s.mu.Unlock()
		}
		if acc != nil {
			acc.MotionSensor.MotionDetected.SetValue(sensor.Motion)
		}
	}
	s.mu.Lock()
	staleSensors := []controls.MotionSensor{}
	for camera := range s.sensorAccessories {
		if cur, _ := controls.GetSensor(camera); !cur.Enabled || cur.HomeKitHidden {
			staleSensors = append(staleSensors, controls.MotionSensor{Camera: camera})
		}
	}
	s.mu.Unlock()
	for _, sensor := range staleSensors {
		if err := s.removeLiveSensorAccessory(sensor, server); err != nil && firstErr == nil {
			firstErr = err
		}
	}
	// Remove accessories whose switch is gone from the store.
	s.mu.Lock()
	stale := []struct {
		slug string
		aid  uint64
	}{}
	for slug, acc := range s.accessories {
		if cur, ok := controls.GetSwitch(slug); !ok || cur.HomeKitHidden {
			stale = append(stale, struct {
				slug string
				aid  uint64
			}{slug, acc.A.Id})
		}
	}
	s.mu.Unlock()
	for _, st := range stale {
		if err := s.removeLiveAccessory(controls.Switch{Slug: st.slug, AID: st.aid}, server); err != nil {
			if firstErr == nil {
				firstErr = err
			}
		}
	}
	server.RefreshConfig()
	if firstErr != nil {
		s.setBridgeSync("error", firstErr.Error())
		log.Error().Err(firstErr).Msg("HomeKit resync finished with failures")
	} else {
		s.setBridgeSync("idle", "")
	}
	return nil
}

// buildSwitchAccessory builds one fresh Switch accessory for a control
// switch, with its HAP aid pre-assigned from the persisted switch aid and
// the remote-update callback wired to the store. Used both by the full
// rebuild in buildAccessories and by the live add in addLiveAccessory.
func buildSwitchAccessory(sw controls.Switch) *accessory.Switch {
	fw := config.Internal.AppVersion
	acc := accessory.NewSwitch(accessory.Info{
		Name: sw.Name, Manufacturer: "Frigate Notify Plus",
		Model: "FNP-Switch", SerialNumber: "FNP-" + sw.Slug, Firmware: fw,
	})
	acc.A.Id = sw.AID
	acc.Switch.On.SetValue(sw.Enabled)
	slug := sw.Slug
	acc.Switch.On.OnValueRemoteUpdate(func(v bool) {
		if _, err := controls.SetSwitch(slug, v, controls.SourceHomeKit); err != nil {
			log.Warn().Err(err).Str("switch", slug).Msg("HomeKit toggle for unknown switch")
		}
	})
	return acc
}

// buildSceneAccessory builds one fresh Switch accessory for a scene.
// Its value is the scene's reflective state. A remote ON activates the
// scene; a remote OFF has no defined inverse, so the reflective state
// is pushed back (the tile snaps back if the scene is still active).
func buildSceneAccessory(sc controls.Scene) *accessory.Switch {
	fw := config.Internal.AppVersion
	acc := accessory.NewSwitch(accessory.Info{
		Name: sc.Name, Manufacturer: "Frigate Notify Plus",
		Model: "FNP-Scene", SerialNumber: "FNP-SCENE-" + sc.Slug, Firmware: fw,
	})
	acc.A.Id = sc.AID
	acc.Switch.On.SetValue(sc.Active)
	slug := sc.Slug
	acc.Switch.On.OnValueRemoteUpdate(func(v bool) {
		if v {
			if _, err := controls.ActivateScene(slug, controls.SourceHomeKit); err != nil {
				log.Warn().Err(err).Str("scene", slug).Msg("HomeKit activation for unknown scene")
			}
			return
		}
		if cur, ok := controls.GetScene(slug); ok {
			acc.Switch.On.SetValue(cur.Active)
		}
	})
	return acc
}

// buildSensorAccessory builds one fresh MotionSensor accessory for a
// camera's motion sensor, aid pre-assigned from the persisted sensor
// aid, current motion state pushed. MotionDetected is read-only in
// HAP, so there is no remote-update callback to wire.
func buildSensorAccessory(sensor controls.MotionSensor) *accessory.MotionSensor {
	fw := config.Internal.AppVersion
	acc := accessory.NewMotionSensor(accessory.Info{
		Name: sensor.Name, Manufacturer: "Frigate Notify Plus",
		Model: "FNP-MotionSensor", SerialNumber: "FNP-SENSOR-" + sensor.Camera, Firmware: fw,
	})
	acc.A.Id = sensor.AID
	acc.MotionSensor.MotionDetected.SetValue(sensor.Motion)
	return acc
}

// buildAccessories builds the bridge plus one fresh Switch accessory per
// control switch. Accessories are passed to NewServer in persisted-aid
// order with their HAP aid pre-assigned from the switch aid, so an
// accessory keeps its HAP identity across restarts (bridge=1, global=2,
// camera=10-99, custom=100+).
func buildAccessories() (*accessory.A, []*accessory.A, map[string]*accessory.Switch, map[string]*accessory.Switch, map[string]*accessory.MotionSensor) {
	fw := config.Internal.AppVersion
	bridge := accessory.NewBridge(accessory.Info{
		Name: BridgeName, Manufacturer: "Frigate Notify Plus",
		Model: "FNP-Bridge", SerialNumber: "FNP-BRIDGE-1", Firmware: fw,
	})
	bridge.A.Id = 1

	bySlug := map[string]*accessory.Switch{}
	sceneBySlug := map[string]*accessory.Switch{}
	sensorByCamera := map[string]*accessory.MotionSensor{}
	var list []*accessory.A
	for _, sw := range controls.ListSwitches() {
		if sw.HomeKitHidden {
			continue // hidden from HomeKit (v0.1.9): no accessory at all
		}
		acc := buildSwitchAccessory(sw)
		bySlug[sw.Slug] = acc
		list = append(list, acc.A)
	}
	for _, sc := range controls.ListScenes() {
		if sc.HomeKitHidden {
			continue
		}
		acc := buildSceneAccessory(sc)
		sceneBySlug[sc.Slug] = acc
		list = append(list, acc.A)
	}
	for _, sensor := range controls.ListSensors() {
		if !sensor.Enabled || sensor.HomeKitHidden {
			continue
		}
		acc := buildSensorAccessory(sensor)
		sensorByCamera[sensor.Camera] = acc
		list = append(list, acc.A)
	}
	return bridge.A, list, bySlug, sceneBySlug, sensorByCamera
}

// loadOrGenerateIdentity reads identity.json, or generates a fresh random
// identity (never a default PIN) and persists it.
func loadOrGenerateIdentity(path string) identity {
	if data, err := os.ReadFile(path); err == nil {
		var id identity
		if err := json.Unmarshal(data, &id); err == nil && validPIN(id.PIN) && validSetupID(id.SetupID) {
			return id
		}
		log.Warn().Msg("HomeKit identity file invalid, generating a fresh identity")
	}
	id := generateIdentity()
	if err := os.MkdirAll(filepath.Dir(path), 0750); err != nil {
		log.Warn().Err(err).Msg("Unable to create HomeKit store directory")
		return id
	}
	if err := os.WriteFile(path, mustJSON(id), 0644); err != nil {
		log.Warn().Err(err).Msg("Unable to persist HomeKit identity")
	}
	return id
}

func mustJSON(v any) []byte {
	b, _ := json.Marshal(v)
	return b
}

// generateIdentity makes a random 8-digit PIN and a random 4-char SetupId.
// The PIN avoids the library's weak-PIN list (all-same-digit, 12345678,
// 87654321); generation retries until the PIN is acceptable.
func generateIdentity() identity {
	for {
		pin := randomDigits(8)
		if !validPIN(pin) {
			continue
		}
		return identity{PIN: pin, SetupID: randomSetupID()}
	}
}

func randomDigits(n int) string {
	var sb strings.Builder
	for range n {
		d, _ := rand.Int(rand.Reader, big.NewInt(10))
		sb.WriteByte(byte('0' + d.Int64()))
	}
	return sb.String()
}

func randomSetupID() string {
	const alphabet = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ"
	var sb strings.Builder
	for range 4 {
		d, _ := rand.Int(rand.Reader, big.NewInt(int64(len(alphabet))))
		sb.WriteByte(alphabet[d.Int64()])
	}
	return sb.String()
}

// validPIN mirrors the library's prepare() check: 8 digits, not all the
// same digit, not 12345678 or 87654321.
func validPIN(pin string) bool {
	if len(pin) != 8 {
		return false
	}
	same := true
	for _, c := range pin {
		if c < '0' || c > '9' {
			return false
		}
		if c != rune(pin[0]) {
			same = false
		}
	}
	if same {
		return false
	}
	return pin != "12345678" && pin != "87654321"
}

func validSetupID(id string) bool {
	if len(id) != 4 {
		return false
	}
	for _, c := range id {
		if (c < '0' || c > '9') && (c < 'A' || c > 'Z') {
			return false
		}
	}
	return true
}
