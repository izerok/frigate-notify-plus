package controls

// Motion sensors (v0.2.0 WS-C): one opt-in HomeKit MotionSensor
// accessory per camera, plus a retained MQTT motion state topic.
//
// The trigger is Frigate's own detection pipeline, not raw pixel
// motion: a review carrying detections, or a tracked-object event,
// marks the camera as "motion detected"; the sensor auto-resets after
// a global quiet period (default 60s, console-adjustable) with no new
// trigger. Notification filters, quiet hours, mute and the control
// switches deliberately do not gate the sensor — it reports what
// Frigate saw, so HomeKit automations can react even while
// notifications are off. Audio-only reviews do not trigger it.
//
// Sensor definitions persist in switches.json next to the switches
// (optional fields, old files read as no sensors) and draw HomeKit
// aids from the custom pool, so aids are never reused or collided.
// Live motion state is in-memory only: a restart starts every sensor
// at "no motion". Deleting a camera (console switch delete, or the
// reconciler pruning a camera Frigate no longer reports) deletes its
// sensor too; re-enabling later allocates a fresh aid.

import (
	"fmt"
	"sort"
	"strings"
	"time"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/rs/zerolog/log"
)

// DefaultMotionResetSeconds is the auto-reset quiet period when the
// store carries no explicit value.
const DefaultMotionResetSeconds = 60

// Motion reset bounds (seconds). The console offers 5s and up; the API
// accepts 1s so tests and impatient users are not blocked.
const (
	MinMotionResetSeconds = 1
	MaxMotionResetSeconds = 3600
)

// MotionSensor is one camera's motion sensor as served by the API and
// the console. Enabled is the opt-in; Motion/LastTriggered are live
// in-memory state.
type MotionSensor struct {
	Camera        string      `json:"camera"`
	Name          string      `json:"name"`
	Enabled       bool        `json:"enabled"`
	Motion        bool        `json:"motion"`
	LastTriggered *time.Time  `json:"last_triggered,omitempty"`
	AID           uint64      `json:"aid"`
	HomeKitHidden bool        `json:"homekit_hidden"`
	HKSync        HKSyncState `json:"hk_sync"`
	HKSyncError   string      `json:"hk_sync_error,omitempty"`
	HKSyncedAt    *time.Time  `json:"hk_synced_at,omitempty"`
	UpdatedAt     time.Time   `json:"updated_at"`
}

// sensorRow is the persisted form of one sensor (camera is the key).
type sensorRow struct {
	Enabled       bool      `json:"enabled"`
	AID           uint64    `json:"aid,omitempty"`
	HomeKitHidden bool      `json:"homekit_hidden,omitempty"`
	UpdatedAt     time.Time `json:"updated_at"`
}

// sensorRuntime is the live motion state of one sensor.
type sensorRuntime struct {
	motion bool
	last   time.Time
	timer  *time.Timer
	gen    int
}

var (
	// sensors and motionResetSeconds are guarded by swMu, the same
	// lock as switches/scenes: they persist in the same file.
	sensors            = map[string]sensorRow{}
	motionResetSeconds int
	sensorState        = map[string]*sensorRuntime{}
	sensorListeners    []func(sensor MotionSensor, kind ChangeKind)
)

// SensorSyncKey is the hkSync map key for a sensor; the colon keeps it
// disjoint from every switch slug ([a-z0-9_] only).
func SensorSyncKey(camera string) string { return "sensor:" + camera }

// RegisterSensorListener adds a fan-out listener for sensor changes:
// ChangeState (motion flip), ChangeStructure (enable/disable/delete),
// ChangeVisibility (HomeKit hide/show).
func RegisterSensorListener(fn func(sensor MotionSensor, kind ChangeKind)) {
	swMu.Lock()
	sensorListeners = append(sensorListeners, fn)
	swMu.Unlock()
}

func notifySensorListeners(sensor MotionSensor, kind ChangeKind) {
	swMu.RLock()
	listeners := append([]func(MotionSensor, ChangeKind){}, sensorListeners...)
	swMu.RUnlock()
	for _, fn := range listeners {
		fn(sensor, kind)
	}
}

// MotionResetSeconds returns the effective auto-reset quiet period.
func MotionResetSeconds() int {
	swMu.RLock()
	defer swMu.RUnlock()
	if motionResetSeconds <= 0 {
		return DefaultMotionResetSeconds
	}
	return motionResetSeconds
}

// SetMotionResetSeconds sets the global auto-reset quiet period and
// re-arms every currently-triggered sensor against its last trigger,
// so shortening the period takes effect immediately instead of after
// the next trigger.
func SetMotionResetSeconds(seconds int) error {
	if seconds < MinMotionResetSeconds || seconds > MaxMotionResetSeconds {
		return fmt.Errorf("motion reset must be between %d and %d seconds", MinMotionResetSeconds, MaxMotionResetSeconds)
	}
	now := time.Now()
	var expired []MotionSensor
	swMu.Lock()
	motionResetSeconds = seconds
	for camera, rt := range sensorState {
		if !rt.motion {
			continue
		}
		remaining := rt.last.Add(time.Duration(seconds) * time.Second).Sub(now)
		if remaining <= 0 {
			rt.motion = false
			rt.gen++
			if rt.timer != nil {
				rt.timer.Stop()
			}
			expired = append(expired, toSensorLocked(camera))
			continue
		}
		armSensorTimerLocked(camera, rt, remaining)
	}
	swMu.Unlock()
	saveSwitches()
	for _, s := range expired {
		notifySensorListeners(s, ChangeState)
	}
	return nil
}

// toSensorLocked builds the API view of one camera's sensor. Caller
// holds swMu. A camera with no row reads as a disabled sensor.
func toSensorLocked(camera string) MotionSensor {
	row := sensors[camera]
	suffix := " 移动"
	if config.ConfigData.Alerts.General.NotifyLanguage() == "en" {
		suffix = " motion"
	}
	name := camera + suffix
	if sw, ok := switches["camera_"+camera]; ok && sw.Name != "" {
		name = sw.Name + suffix
	}
	s := MotionSensor{
		Camera: camera, Name: name, Enabled: row.Enabled,
		AID: row.AID, HomeKitHidden: row.HomeKitHidden,
		UpdatedAt: row.UpdatedAt,
	}
	if rt, ok := sensorState[camera]; ok {
		s.Motion = rt.motion && row.Enabled
		if !rt.last.IsZero() {
			t := rt.last
			s.LastTriggered = &t
		}
	}
	st, errMsg, at := HKSyncFor(SensorSyncKey(camera))
	s.HKSync, s.HKSyncError, s.HKSyncedAt = st, errMsg, at
	if row.Enabled && row.HomeKitHidden {
		s.HKSync = HKSyncHidden
	}
	return s
}

// ListSensors returns one sensor row per known camera (camera switches
// plus any sensor rows), sorted by camera. Disabled sensors are
// included so the console can offer the opt-in toggle.
func ListSensors() []MotionSensor {
	swMu.RLock()
	defer swMu.RUnlock()
	cameras := map[string]bool{}
	for _, row := range switches {
		if row.Type == TypeCamera {
			cameras[row.Target.ID] = true
		}
	}
	for camera := range sensors {
		cameras[camera] = true
	}
	out := make([]MotionSensor, 0, len(cameras))
	for camera := range cameras {
		out = append(out, toSensorLocked(camera))
	}
	sort.Slice(out, func(i, j int) bool { return out[i].Camera < out[j].Camera })
	return out
}

// GetSensor returns one camera's sensor. ok is false only for an
// empty camera id; an unknown camera reads as a disabled sensor.
func GetSensor(camera string) (MotionSensor, bool) {
	if camera == "" {
		return MotionSensor{}, false
	}
	swMu.RLock()
	defer swMu.RUnlock()
	return toSensorLocked(camera), true
}

// validateCameraID mirrors the camera-target rule: no topic-hostile
// characters, so the MQTT topic and the sensor key stay unambiguous.
func validateCameraID(camera string) error {
	if camera == "" {
		return fmt.Errorf("camera id must not be empty")
	}
	if strings.ContainsAny(camera, "/# ") {
		return fmt.Errorf("camera id %q is not a valid camera id", camera)
	}
	return nil
}

// SetSensorEnabled flips one camera's opt-in. Enabling allocates a
// never-reused aid on first use; disabling keeps the row (and aid),
// clears live motion, and removes the accessory / retained state via
// the transports.
func SetSensorEnabled(camera string, enabled bool) (MotionSensor, error) {
	if err := validateCameraID(camera); err != nil {
		return MotionSensor{}, err
	}
	swMu.Lock()
	row, exists := sensors[camera]
	if enabled && row.AID == 0 {
		row.AID = nextCustomAID
		nextCustomAID++
	}
	changed := !exists || row.Enabled != enabled
	row.Enabled = enabled
	row.UpdatedAt = time.Now()
	sensors[camera] = row
	if !enabled {
		clearSensorRuntimeLocked(camera)
	}
	s := toSensorLocked(camera)
	swMu.Unlock()

	saveSwitches()
	if changed {
		notifySensorListeners(s, ChangeStructure)
		// Transports update hk_sync synchronously in the listener.
		if cur, ok := GetSensor(camera); ok {
			s = cur
		}
	}
	return s, nil
}

// SetSensorHomeKitHidden toggles whether an enabled sensor appears in
// HomeKit, mirroring switches (aid kept, MQTT/console unaffected).
func SetSensorHomeKitHidden(camera string, hidden bool) (MotionSensor, error) {
	if err := validateCameraID(camera); err != nil {
		return MotionSensor{}, err
	}
	swMu.Lock()
	row, ok := sensors[camera]
	if !ok {
		swMu.Unlock()
		return MotionSensor{}, fmt.Errorf("unknown sensor %q (enable it first)", camera)
	}
	changed := row.HomeKitHidden != hidden
	row.HomeKitHidden = hidden
	row.UpdatedAt = time.Now()
	sensors[camera] = row
	s := toSensorLocked(camera)
	swMu.Unlock()

	saveSwitches()
	if changed {
		notifySensorListeners(s, ChangeVisibility)
		if cur, ok := GetSensor(camera); ok {
			s = cur
		}
	}
	return s, nil
}

// TriggerMotion marks a camera's sensor as motion-detected and
// (re)arms the auto-reset timer. A no-op for cameras without an
// enabled sensor. Repeated triggers only extend the quiet period;
// listeners hear the OFF->ON flip and the later reset, not every
// trigger.
func TriggerMotion(camera string) {
	if camera == "" {
		return
	}
	now := time.Now()
	swMu.Lock()
	row, ok := sensors[camera]
	if !ok || !row.Enabled {
		swMu.Unlock()
		return
	}
	rt := sensorState[camera]
	if rt == nil {
		rt = &sensorRuntime{}
		sensorState[camera] = rt
	}
	flipped := !rt.motion
	rt.motion = true
	rt.last = now
	reset := motionResetSeconds
	if reset <= 0 {
		reset = DefaultMotionResetSeconds
	}
	armSensorTimerLocked(camera, rt, time.Duration(reset)*time.Second)
	s := toSensorLocked(camera)
	swMu.Unlock()

	if flipped {
		log.Debug().Str("camera", camera).Msg("Motion sensor triggered")
		notifySensorListeners(s, ChangeState)
	}
}

// armSensorTimerLocked (re)arms the reset timer. Caller holds swMu.
// The generation counter makes a timer that fires after a re-arm (or
// a disable/delete) a no-op.
func armSensorTimerLocked(camera string, rt *sensorRuntime, d time.Duration) {
	rt.gen++
	gen := rt.gen
	if rt.timer != nil {
		rt.timer.Stop()
	}
	rt.timer = time.AfterFunc(d, func() { expireSensor(camera, gen) })
}

// expireSensor resets one sensor to no-motion when its quiet period
// elapses without a new trigger.
func expireSensor(camera string, gen int) {
	swMu.Lock()
	rt, ok := sensorState[camera]
	if !ok || rt.gen != gen || !rt.motion {
		swMu.Unlock()
		return
	}
	rt.motion = false
	s := toSensorLocked(camera)
	swMu.Unlock()
	notifySensorListeners(s, ChangeState)
}

// clearSensorRuntimeLocked stops the timer and clears live motion.
// Caller holds swMu.
func clearSensorRuntimeLocked(camera string) {
	if rt, ok := sensorState[camera]; ok {
		rt.gen++
		if rt.timer != nil {
			rt.timer.Stop()
		}
		rt.motion = false
	}
}

// deleteSensorLocked removes one sensor row + runtime. Caller holds
// swMu; returns the sensor view to notify with, or false if absent.
func deleteSensorLocked(camera string) (MotionSensor, bool) {
	if _, ok := sensors[camera]; !ok {
		return MotionSensor{}, false
	}
	s := toSensorLocked(camera)
	s.Enabled = false
	s.Motion = false
	delete(sensors, camera)
	clearSensorRuntimeLocked(camera)
	delete(sensorState, camera)
	return s, true
}

// DeleteSensor removes one camera's sensor entirely (aid never
// reused). Used when the camera itself is deleted.
func DeleteSensor(camera string) bool {
	swMu.Lock()
	s, ok := deleteSensorLocked(camera)
	swMu.Unlock()
	if !ok {
		return false
	}
	saveSwitches()
	notifySensorListeners(s, ChangeStructure)
	deleteHKSync(SensorSyncKey(camera))
	return true
}

// PruneSensors drops sensors for cameras no longer in the known list
// (the reconciler's camera list) and returns the pruned cameras.
func PruneSensors(known []string) []string {
	keep := make(map[string]bool, len(known))
	for _, c := range known {
		keep[c] = true
	}
	swMu.Lock()
	var pruned []MotionSensor
	for camera := range sensors {
		if !keep[camera] {
			if s, ok := deleteSensorLocked(camera); ok {
				pruned = append(pruned, s)
			}
		}
	}
	swMu.Unlock()
	if len(pruned) == 0 {
		return nil
	}
	saveSwitches()
	var cameras []string
	for _, s := range pruned {
		cameras = append(cameras, s.Camera)
		notifySensorListeners(s, ChangeStructure)
		deleteHKSync(SensorSyncKey(s.Camera))
	}
	return cameras
}

// resetSensorsLocked clears all live sensor state for a store reload.
// Caller holds swMu.
func resetSensorsLocked() {
	for _, rt := range sensorState {
		rt.gen++
		if rt.timer != nil {
			rt.timer.Stop()
		}
	}
	sensorState = map[string]*sensorRuntime{}
}
