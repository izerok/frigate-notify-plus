package notifier

import (
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"sort"
	"sync"
	"time"

	"github.com/rs/zerolog/log"

	"github.com/izerok/frigate-notify-plus/config"
)

// MuteEntry is one active timed mute as returned by the mute API. Scope is
// "camera" for a per-camera mute (Camera set) or "global" for the
// all-cameras timed mute (Camera empty).
type MuteEntry struct {
	Scope            string    `json:"scope"`
	Camera           string    `json:"camera"`
	Until            time.Time `json:"until"`
	RemainingSeconds int64     `json:"remaining_seconds"`
	// Reason is an optional why (maintenance/guests/sleep/other), shown
	// wherever the mute is listed so a quiet house explains itself.
	Reason string `json:"reason,omitempty"`
}

// ValidMuteReason reports whether r is an accepted mute reason.
func ValidMuteReason(r string) bool {
	switch r {
	case "", "maintenance", "guests", "sleep", "other":
		return true
	}
	return false
}

var (
	muteMu           sync.RWMutex
	mutes            map[string]time.Time
	muteReasons      map[string]string
	globalMute       time.Time // zero = no global timed mute
	globalMuteReason string
)

// muteFilePath is mute.json next to the config file.
func muteFilePath() string {
	return filepath.Join(filepath.Dir(config.ConfigFile), "mute.json")
}

// muteFile is the on-disk shape. The pre-v0.2.0 file was a flat
// camera->until map; LoadMutes still reads that shape.
type muteFile struct {
	Cameras      map[string]time.Time `json:"cameras,omitempty"`
	GlobalUntil  *time.Time           `json:"global_until,omitempty"`
	Reasons      map[string]string    `json:"reasons,omitempty"`
	GlobalReason string               `json:"global_reason,omitempty"`
}

// MuteCamera mutes a camera until the given time and persists best-effort.
func MuteCameraUntil(camera string, until time.Time) error {
	return muteCameraUntilReason(camera, until, "")
}

func muteCameraUntilReason(camera string, until time.Time, reason string) error {
	if camera == "" {
		return fmt.Errorf("camera must not be empty")
	}
	if !ValidMuteReason(reason) {
		return fmt.Errorf("invalid mute reason %q", reason)
	}
	muteMu.Lock()
	if mutes == nil {
		mutes = make(map[string]time.Time)
	}
	if muteReasons == nil {
		muteReasons = make(map[string]string)
	}
	mutes[camera] = until
	if reason == "" {
		delete(muteReasons, camera)
	} else {
		muteReasons[camera] = reason
	}
	muteMu.Unlock()
	saveMutes()
	return nil
}

// MuteCamera mutes a camera for the given number of minutes (1..4320) and
// returns when the mute expires. The mute is persisted best-effort.
func MuteCamera(camera string, minutes int) (time.Time, error) {
	return MuteCameraReason(camera, minutes, "")
}

// MuteCameraReason is MuteCamera with an optional reason tag.
func MuteCameraReason(camera string, minutes int, reason string) (time.Time, error) {
	if minutes < 1 || minutes > 4320 {
		return time.Time{}, fmt.Errorf("minutes must be between 1 and 4320")
	}
	until := time.Now().Add(time.Duration(minutes) * time.Minute)
	if err := muteCameraUntilReason(camera, until, reason); err != nil {
		return time.Time{}, err
	}
	return until, nil
}

// UnmuteCamera removes a camera's mute, reporting whether one existed.
func UnmuteCamera(camera string) bool {
	muteMu.Lock()
	_, ok := mutes[camera]
	if ok {
		delete(mutes, camera)
		delete(muteReasons, camera)
	}
	muteMu.Unlock()
	if ok {
		saveMutes()
		go flushRecapScope("camera:" + camera)
	}
	return ok
}

// MuteGlobalUntil sets the all-cameras timed mute (the Telegram
// "全部静默" button and the console global mute). It is a timed layer
// only: it never flips the global control switch, so HomeKit/MQTT switch
// state is untouched, and it expires on its own.
func MuteGlobalUntil(until time.Time) {
	muteMu.Lock()
	globalMute = until
	globalMuteReason = ""
	muteMu.Unlock()
	saveMutes()
}

// MuteGlobal mutes all cameras for the given number of minutes (1..4320).
func MuteGlobal(minutes int) (time.Time, error) {
	return MuteGlobalReason(minutes, "")
}

// MuteGlobalReason is MuteGlobal with an optional reason tag.
func MuteGlobalReason(minutes int, reason string) (time.Time, error) {
	if minutes < 1 || minutes > 4320 {
		return time.Time{}, fmt.Errorf("minutes must be between 1 and 4320")
	}
	if !ValidMuteReason(reason) {
		return time.Time{}, fmt.Errorf("invalid mute reason %q", reason)
	}
	until := time.Now().Add(time.Duration(minutes) * time.Minute)
	muteMu.Lock()
	globalMute = until
	globalMuteReason = reason
	muteMu.Unlock()
	saveMutes()
	return until, nil
}

// UnmuteGlobal clears the global timed mute, reporting whether one existed.
func UnmuteGlobal() bool {
	muteMu.Lock()
	ok := !globalMute.IsZero()
	globalMute = time.Time{}
	globalMuteReason = ""
	muteMu.Unlock()
	if ok {
		saveMutes()
		go flushRecapScope("global")
	}
	return ok
}

// GlobalMuted reports whether the global timed mute is active, and until when.
func GlobalMuted() (bool, time.Time) {
	muteMu.Lock()
	defer muteMu.Unlock()
	if globalMute.IsZero() || !globalMute.After(time.Now()) {
		globalMute = time.Time{}
		globalMuteReason = ""
		return false, time.Time{}
	}
	return true, globalMute
}

// ListMutes returns the active mutes (global first, then cameras sorted by
// name), pruned of expired entries.
func ListMutes() []MuteEntry {
	now := time.Now()
	muteMu.Lock()
	pruned := false
	out := make([]MuteEntry, 0)
	if !globalMute.IsZero() {
		if !globalMute.After(now) {
			globalMute = time.Time{}
			globalMuteReason = ""
			pruned = true
		} else {
			out = append(out, MuteEntry{
				Scope:            "global",
				Until:            globalMute,
				RemainingSeconds: int64(time.Until(globalMute).Seconds()),
				Reason:           globalMuteReason,
			})
		}
	}
	cameras := make([]MuteEntry, 0)
	for camera, until := range mutes {
		if !until.After(now) {
			delete(mutes, camera)
			delete(muteReasons, camera)
			pruned = true
			continue
		}
		cameras = append(cameras, MuteEntry{
			Scope:            "camera",
			Camera:           camera,
			Until:            until,
			RemainingSeconds: int64(time.Until(until).Seconds()),
			Reason:           muteReasons[camera],
		})
	}
	muteMu.Unlock()
	if pruned {
		saveMutes()
	}
	sort.Slice(cameras, func(i, j int) bool { return cameras[i].Camera < cameras[j].Camera })
	return append(out, cameras...)
}

// IsMuted reports whether a camera is currently muted (per-camera mute
// only; the global timed mute is GlobalMuted), and until when.
func IsMuted(camera string) (bool, time.Time) {
	muteMu.Lock()
	defer muteMu.Unlock()
	until, ok := mutes[camera]
	if !ok {
		return false, time.Time{}
	}
	if !until.After(time.Now()) {
		delete(mutes, camera)
		delete(muteReasons, camera)
		return false, time.Time{}
	}
	return true, until
}

// LoadMutes reads mute.json next to the config file. A missing or corrupt
// file is not fatal: a warning is logged and muting starts empty. The
// pre-v0.2.0 flat camera->until shape is still accepted.
func LoadMutes() {
	reset := func() {
		muteMu.Lock()
		mutes = make(map[string]time.Time)
		muteReasons = make(map[string]string)
		globalMute = time.Time{}
		globalMuteReason = ""
		muteMu.Unlock()
	}
	data, err := os.ReadFile(muteFilePath())
	if err != nil {
		if !os.IsNotExist(err) {
			log.Warn().Err(err).Msg("Unable to read mute file, starting with no mutes")
		}
		reset()
		return
	}
	var loaded muteFile
	if err := json.Unmarshal(data, &loaded); err != nil || (loaded.Cameras == nil && loaded.GlobalUntil == nil) {
		// Legacy flat shape (or corrupt): try camera->until map.
		var flat map[string]time.Time
		if ferr := json.Unmarshal(data, &flat); ferr != nil {
			log.Warn().Err(err).Msg("Unable to parse mute file, starting with no mutes")
			reset()
			return
		}
		loaded = muteFile{Cameras: flat}
	}
	if loaded.Cameras == nil {
		loaded.Cameras = make(map[string]time.Time)
	}
	now := time.Now()
	for camera, until := range loaded.Cameras {
		if !until.After(now) {
			delete(loaded.Cameras, camera)
			delete(loaded.Reasons, camera)
		}
	}
	muteMu.Lock()
	mutes = loaded.Cameras
	muteReasons = make(map[string]string)
	for camera, reason := range loaded.Reasons {
		if _, ok := mutes[camera]; ok && ValidMuteReason(reason) && reason != "" {
			muteReasons[camera] = reason
		}
	}
	globalMute = time.Time{}
	globalMuteReason = ""
	if loaded.GlobalUntil != nil && loaded.GlobalUntil.After(now) {
		globalMute = *loaded.GlobalUntil
		if ValidMuteReason(loaded.GlobalReason) {
			globalMuteReason = loaded.GlobalReason
		}
	}
	muteMu.Unlock()
}

// saveMutes persists the current mutes best-effort; failures only warn.
func saveMutes() {
	muteMu.RLock()
	snapshot := muteFile{Cameras: make(map[string]time.Time, len(mutes))}
	for camera, until := range mutes {
		snapshot.Cameras[camera] = until
	}
	if len(muteReasons) > 0 {
		snapshot.Reasons = make(map[string]string, len(muteReasons))
		for camera, reason := range muteReasons {
			if _, ok := mutes[camera]; ok && reason != "" {
				snapshot.Reasons[camera] = reason
			}
		}
	}
	if !globalMute.IsZero() {
		until := globalMute
		snapshot.GlobalUntil = &until
		snapshot.GlobalReason = globalMuteReason
	}
	muteMu.RUnlock()
	data, err := json.Marshal(snapshot)
	if err != nil {
		log.Warn().Err(err).Msg("Unable to encode mutes")
		return
	}
	if err := os.WriteFile(muteFilePath(), data, 0644); err != nil {
		log.Warn().Err(err).Msg("Unable to save mutes")
	}
}
