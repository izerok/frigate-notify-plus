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
// Constraints the implementation must respect (all verified against the
// pinned library, see the v0.1.3 plan §3):
//   - The library has no dynamic add/remove API: adding or removing a
//     switch restarts the HAP server only (pairing is unaffected).
//   - Accessory ids are pre-assigned from the persisted switch aids
//     (bridge=1, global=2, camera=10-99, custom=100+), so an accessory
//     keeps its HAP identity across restarts.
//   - Accessories are rebuilt FRESH from the switch store on every start.
//     Reusing an accessory object across NewServer calls trips a bug in
//     the pinned library (its TestConfigHash fails the same way): a
//     service added after the first NewServer call collides on iid 1.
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
}

// Service owns the embedded HAP server.
type Service struct {
	mu sync.Mutex

	dataDir string
	store   hap.Store
	id      identity

	enabled         bool
	server          *hap.Server
	cancel          context.CancelFunc
	running         bool
	restartRequired bool
	restartPending  bool
	lastErr         error
	accessories     map[string]*accessory.Switch // slug -> live accessory
	accessoryCount  int
}

// New creates the service for a data directory. It loads (or generates and
// persists) the pairing identity and registers the switch-store listener,
// but does not start the server — call Start after the config is loaded.
func New(dataDir string) *Service {
	s := &Service{
		dataDir:     dataDir,
		accessories: map[string]*accessory.Switch{},
	}
	s.store = hap.NewFsStore(StoreDir(dataDir))
	s.id = loadOrGenerateIdentity(identityPath(dataDir))
	controls.RegisterChangeListener(s.onSwitchChanged)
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
	bridge, switches, bySlug := buildAccessories()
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
	s.accessoryCount = len(switches)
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
	s.accessoryCount = 0
	s.running = false
	s.mu.Unlock()
	if cancel != nil {
		cancel()
	}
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

// NoteRename records that a switch was renamed. The running server keeps
// the old accessory name until the next HAP restart, and iOS may keep
// showing the old name even then (it caches accessory names), so the
// console must say so.
func (s *Service) NoteRename() {
	s.mu.Lock()
	s.restartRequired = true
	s.mu.Unlock()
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
		AccessoryCount:  s.accessoryCount,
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

// onSwitchChanged fans store changes into the running bridge. A state flip
// pushes the value to the accessory (SetValue does not fire the remote
// callback, so there is no echo loop). A structure change (create/delete)
// restarts the HAP server only, with accessories rebuilt fresh.
func (s *Service) onSwitchChanged(sw controls.Switch, kind controls.ChangeKind, source string) {
	s.mu.Lock()
	running := s.running
	acc, known := s.accessories[sw.Slug]
	s.mu.Unlock()
	switch kind {
	case controls.ChangeState:
		if known {
			acc.Switch.On.SetValue(sw.Enabled)
			return
		}
		// The running server has no accessory for this switch (it was
		// created after the last restart and the restart has not run yet).
		// Flag it instead of dropping the state silently.
		s.mu.Lock()
		s.restartRequired = true
		s.mu.Unlock()
	case controls.ChangeStructure:
		if running {
			go func() {
				if err := s.Restart(); err != nil {
					log.Error().Err(err).Msg("Unable to restart HomeKit bridge after switch change")
				}
			}()
		} else {
			s.mu.Lock()
			s.restartRequired = true
			s.mu.Unlock()
		}
	}
}

// buildAccessories builds the bridge plus one fresh Switch accessory per
// control switch. Accessories are passed to NewServer in persisted-aid
// order with their HAP aid pre-assigned from the switch aid, so an
// accessory keeps its HAP identity across restarts (bridge=1, global=2,
// camera=10-99, custom=100+).
func buildAccessories() (*accessory.A, []*accessory.A, map[string]*accessory.Switch) {
	fw := config.Internal.AppVersion
	bridge := accessory.NewBridge(accessory.Info{
		Name: BridgeName, Manufacturer: "Frigate Notify Plus",
		Model: "FNP-Bridge", SerialNumber: "FNP-BRIDGE-1", Firmware: fw,
	})
	bridge.A.Id = 1

	bySlug := map[string]*accessory.Switch{}
	var list []*accessory.A
	for _, sw := range controls.ListSwitches() {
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
		bySlug[sw.Slug] = acc
		list = append(list, acc.A)
	}
	return bridge.A, list, bySlug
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
