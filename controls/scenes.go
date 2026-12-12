package controls

// Scenes (v0.2.0 WS-C): a named set of switch target states （离家 /
// 在家 / 夜间 / custom) applied in one action from the console, over
// MQTT, or from HomeKit.
//
// A scene's state is reflective, not stored: it reads ON exactly when
// every action's switch currently matches its target. That makes the
// HomeKit scene switch and the MQTT retained state truthful at all
// times — flip any member switch by hand and the scene reads OFF — and
// gives HomeKit automations a real trigger ("when 离家 turns on").
// Turning a scene OFF from HomeKit/MQTT is therefore a no-op (there is
// no defined inverse); the transports re-push the reflective state.
//
// Scenes persist in switches.json next to the switches (same file, one
// atomic rewrite) and draw HomeKit aids from the custom-switch pool, so
// aids are never reused or collided. An action may reference a switch
// that has since been deleted: the scene then never reads active and
// activation skips the missing switch (logged), so the user can see and
// fix the dangling reference in the console instead of losing it
// silently.

import (
	"fmt"
	"sort"
	"strings"
	"sync"
	"time"

	"github.com/rs/zerolog/log"
)

// SceneAction is one member of a scene: set switch Slug to On.
type SceneAction struct {
	Slug string `json:"slug"`
	On   bool   `json:"on"`
}

// Scene is one scene as served by the API and the console. Active is
// computed at read time (all actions match, and the bound Frigate
// profile — when set — is the active one), never persisted.
// FrigateProfile binds the scene to a Frigate profile (v0.4.0 WS-D1):
// empty leaves the profile untouched on activation, "none"
// deactivates it, anything else activates that profile. Scene
// schedules thereby double as the profile scheduler Frigate
// deliberately does not ship.
type Scene struct {
	Slug           string        `json:"slug"`
	Name           string        `json:"name"`
	Actions        []SceneAction `json:"actions"`
	FrigateProfile string        `json:"frigate_profile,omitempty"`
	Active         bool          `json:"active"`
	AID            uint64        `json:"aid"`
	HomeKitHidden  bool          `json:"homekit_hidden"`
	UpdatedAt      time.Time     `json:"updated_at"`
}

// sceneRow is the persisted form of one scene (the slug is the map key).
type sceneRow struct {
	Name           string        `json:"name"`
	Actions        []SceneAction `json:"actions"`
	FrigateProfile string        `json:"frigate_profile,omitempty"`
	AID            uint64        `json:"aid,omitempty"`
	HomeKitHidden  bool          `json:"homekit_hidden,omitempty"`
	UpdatedAt      time.Time     `json:"updated_at"`
}

// MaxSceneActions bounds one scene's member list.
const MaxSceneActions = 32

var (
	// scenes is guarded by swMu, the same lock as switches: scene
	// state reads switch rows, and both persist in one file.
	scenes         = map[string]sceneRow{}
	sceneListeners []func(sc Scene, kind ChangeKind, source string)
	// sceneActivateListeners run after a scene's switch actions are
	// applied (the events package publishes the bound Frigate
	// profile there). frigateProfileProvider reports the active
	// Frigate profile for the reflective Active computation; both
	// are registered by the events package so controls stays free
	// of MQTT/notifier imports.
	sceneActivateListeners []func(sc Scene, source string)
	frigateProfileProvider func() (string, bool)
	sceneActivateMu        sync.RWMutex
)

// RegisterSceneActivateListener adds a fan-out listener run after a
// scene activation applies its switch actions.
func RegisterSceneActivateListener(fn func(sc Scene, source string)) {
	sceneActivateMu.Lock()
	sceneActivateListeners = append(sceneActivateListeners, fn)
	sceneActivateMu.Unlock()
}

// SetFrigateProfileProvider registers the active-profile reader used
// by the reflective scene state. The provider must not call back
// into controls (it runs under swMu).
func SetFrigateProfileProvider(fn func() (string, bool)) {
	sceneActivateMu.Lock()
	frigateProfileProvider = fn
	sceneActivateMu.Unlock()
}

// RegisterSceneListener adds a fan-out listener for scene structure
// changes (create/update/delete/hide use the same ChangeKind values as
// switches). Reflective state changes are not notified here: transports
// already hear every switch flip and recompute scene state from it.
func RegisterSceneListener(fn func(sc Scene, kind ChangeKind, source string)) {
	swMu.Lock()
	sceneListeners = append(sceneListeners, fn)
	swMu.Unlock()
}

func notifySceneListeners(sc Scene, kind ChangeKind, source string) {
	swMu.RLock()
	listeners := append([]func(Scene, ChangeKind, string){}, sceneListeners...)
	swMu.RUnlock()
	for _, fn := range listeners {
		fn(sc, kind, source)
	}
}

// sceneActiveLocked reports whether every action matches its switch's
// current state. Caller holds swMu (read or write). A scene with no
// actions is never active (creation requires at least one).
func sceneActiveLocked(row sceneRow) bool {
	if len(row.Actions) == 0 {
		return false
	}
	for _, a := range row.Actions {
		sw, ok := switches[a.Slug]
		if !ok || sw.Enabled != a.On {
			return false
		}
	}
	if row.FrigateProfile != "" {
		sceneActivateMu.RLock()
		provider := frigateProfileProvider
		sceneActivateMu.RUnlock()
		if provider == nil {
			return false // bound but profile state unknown: not active
		}
		active, known := provider()
		if !known || active != row.FrigateProfile {
			return false
		}
	}
	return true
}

// ValidateFrigateProfile checks a scene's profile binding: empty
// (untouched) or a plain profile name / "none" with no topic
// wildcards or separators.
func ValidateFrigateProfile(profile string) error {
	if profile == "" {
		return nil
	}
	if len(profile) > 128 || strings.ContainsAny(profile, "/+#\x00") {
		return fmt.Errorf("frigate_profile %q is not a valid profile name", profile)
	}
	return nil
}

func toScene(slug string, row sceneRow) Scene {
	// Caller holds swMu.
	return Scene{
		Slug: slug, Name: row.Name, Actions: row.Actions,
		FrigateProfile: row.FrigateProfile,
		Active:         sceneActiveLocked(row), AID: row.AID,
		HomeKitHidden: row.HomeKitHidden, UpdatedAt: row.UpdatedAt,
	}
}

// ListScenes returns all scenes sorted by slug, with reflective state.
func ListScenes() []Scene {
	swMu.RLock()
	defer swMu.RUnlock()
	out := make([]Scene, 0, len(scenes))
	for slug, row := range scenes {
		out = append(out, toScene(slug, row))
	}
	sort.Slice(out, func(i, j int) bool { return out[i].Slug < out[j].Slug })
	return out
}

// GetScene returns one scene by slug.
func GetScene(slug string) (Scene, bool) {
	swMu.RLock()
	defer swMu.RUnlock()
	row, ok := scenes[slug]
	if !ok {
		return Scene{}, false
	}
	return toScene(slug, row), true
}

// ValidateSceneActions checks a scene's member list: at least one
// action, no duplicate switch, every referenced switch exists (at
// write time; a later delete leaves a dangling action by design).
func ValidateSceneActions(actions []SceneAction) error {
	if len(actions) == 0 {
		return fmt.Errorf("a scene needs at least one switch action")
	}
	if len(actions) > MaxSceneActions {
		return fmt.Errorf("at most %d switch actions per scene", MaxSceneActions)
	}
	seen := map[string]bool{}
	swMu.RLock()
	defer swMu.RUnlock()
	for _, a := range actions {
		if seen[a.Slug] {
			return fmt.Errorf("switch %q appears twice in the scene", a.Slug)
		}
		seen[a.Slug] = true
		if _, ok := switches[a.Slug]; !ok {
			return fmt.Errorf("unknown switch %q in scene actions", a.Slug)
		}
	}
	return nil
}

// CreateScene adds a scene without a Frigate profile binding.
func CreateScene(name, slug string, actions []SceneAction) (Scene, error) {
	return CreateSceneWithProfile(name, slug, actions, "")
}

// CreateSceneWithProfile adds a scene, assigns it a never-reused aid
// from the custom pool, persists it and notifies the transports.
func CreateSceneWithProfile(name, slug string, actions []SceneAction, frigateProfile string) (Scene, error) {
	frigateProfile = strings.TrimSpace(frigateProfile)
	if err := ValidateFrigateProfile(frigateProfile); err != nil {
		return Scene{}, err
	}
	if strings.TrimSpace(name) == "" {
		return Scene{}, fmt.Errorf("name must not be empty")
	}
	if err := ValidateSlug(slug); err != nil {
		return Scene{}, err
	}
	if err := ValidateSceneActions(actions); err != nil {
		return Scene{}, err
	}
	swMu.Lock()
	if _, exists := scenes[slug]; exists {
		swMu.Unlock()
		return Scene{}, fmt.Errorf("scene %q already exists", slug)
	}
	row := sceneRow{
		Name: name, Actions: actions, FrigateProfile: frigateProfile,
		AID: nextCustomAID, UpdatedAt: time.Now(),
	}
	nextCustomAID++
	scenes[slug] = row
	sc := toScene(slug, row)
	swMu.Unlock()

	saveSwitches()
	notifySceneListeners(sc, ChangeStructure, SourceConsole)
	return sc, nil
}

// UpdateScene replaces a scene's name and actions, preserving its
// Frigate profile binding.
func UpdateScene(slug, name string, actions []SceneAction) (Scene, error) {
	return updateScene(slug, name, actions, nil)
}

// UpdateSceneWithProfile replaces a scene's name, actions and
// Frigate profile binding (slug and aid are stable, so MQTT topics
// and the HomeKit identity survive).
func UpdateSceneWithProfile(slug, name string, actions []SceneAction, frigateProfile string) (Scene, error) {
	return updateScene(slug, name, actions, &frigateProfile)
}

func updateScene(slug, name string, actions []SceneAction, frigateProfile *string) (Scene, error) {
	if frigateProfile != nil {
		trimmed := strings.TrimSpace(*frigateProfile)
		if err := ValidateFrigateProfile(trimmed); err != nil {
			return Scene{}, err
		}
		frigateProfile = &trimmed
	}
	if strings.TrimSpace(name) == "" {
		return Scene{}, fmt.Errorf("name must not be empty")
	}
	if err := ValidateSceneActions(actions); err != nil {
		return Scene{}, err
	}
	swMu.Lock()
	row, ok := scenes[slug]
	if !ok {
		swMu.Unlock()
		return Scene{}, fmt.Errorf("unknown scene %q", slug)
	}
	renamed := row.Name != name
	row.Name = name
	row.Actions = actions
	if frigateProfile != nil {
		row.FrigateProfile = *frigateProfile
	}
	row.UpdatedAt = time.Now()
	scenes[slug] = row
	sc := toScene(slug, row)
	swMu.Unlock()

	saveSwitches()
	kind := ChangeStructure
	if renamed {
		kind = ChangeRename
	}
	notifySceneListeners(sc, kind, SourceConsole)
	// An actions-only edit can also change the reflective state; the
	// transports recompute it on the structure event either way.
	return sc, nil
}

// DeleteScene removes a scene. Member switches are untouched; the aid
// is never reused.
func DeleteScene(slug string) (Scene, error) {
	swMu.Lock()
	row, ok := scenes[slug]
	if !ok {
		swMu.Unlock()
		return Scene{}, fmt.Errorf("unknown scene %q", slug)
	}
	delete(scenes, slug)
	sc := toScene(slug, row)
	swMu.Unlock()

	saveSwitches()
	notifySceneListeners(sc, ChangeStructure, SourceConsole)
	return sc, nil
}

// SetSceneHomeKitHidden toggles whether a scene appears in HomeKit,
// mirroring the switch behaviour (aid kept, MQTT/console unaffected).
func SetSceneHomeKitHidden(slug string, hidden bool) (Scene, error) {
	swMu.Lock()
	row, ok := scenes[slug]
	if !ok {
		swMu.Unlock()
		return Scene{}, fmt.Errorf("unknown scene %q", slug)
	}
	changed := row.HomeKitHidden != hidden
	row.HomeKitHidden = hidden
	row.UpdatedAt = time.Now()
	scenes[slug] = row
	sc := toScene(slug, row)
	swMu.Unlock()

	saveSwitches()
	if changed {
		notifySceneListeners(sc, ChangeVisibility, SourceConsole)
	}
	return sc, nil
}

// ActivateScene applies every action through SetSwitch (source 场景）,
// so MQTT, HomeKit and last_command_source all update per member.
// Actions referencing a deleted switch are skipped and logged. The
// returned scene carries the post-activation reflective state.
func ActivateScene(slug, source string) (Scene, error) {
	source = NormalizeSource(source)
	swMu.RLock()
	row, ok := scenes[slug]
	swMu.RUnlock()
	if !ok {
		return Scene{}, fmt.Errorf("unknown scene %q", slug)
	}
	for _, a := range row.Actions {
		if _, err := SetSwitch(a.Slug, a.On, SourceScene); err != nil {
			log.Warn().Err(err).Str("scene", slug).Str("switch", a.Slug).
				Msg("Scene action skipped: switch no longer exists")
		}
	}
	log.Info().Str("scene", slug).Str("source", source).Msg("Scene activated")
	sc, _ := GetScene(slug)
	sceneActivateMu.RLock()
	listeners := append([]func(Scene, string){}, sceneActivateListeners...)
	sceneActivateMu.RUnlock()
	for _, fn := range listeners {
		fn(sc, source)
	}
	// The profile publish is asynchronous (state echo arrives over
	// MQTT), so the returned Active may still read false for a
	// profile-bound scene until the echo lands.
	sc, _ = GetScene(slug)
	return sc, nil
}
