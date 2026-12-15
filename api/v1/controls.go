package apiv1

import (
	"context"
	"net/http"

	"github.com/danielgtaylor/huma/v2"
	"github.com/rs/zerolog/log"
	"github.com/skip2/go-qrcode"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/controls"
	"github.com/izerok/frigate-notify-plus/events"
	"github.com/izerok/frigate-notify-plus/homekit"
)

// HomeKitService is the embedded HAP bridge, wired by main.go. Handlers
// that need it answer 503 while it is nil (it is only nil in tests that do
// not start the bridge).
var HomeKitService *homekit.Service

type ControlsListOutput struct {
	Body struct {
		Switches []controls.Switch `json:"switches"`
	}
}

type ControlOutput struct {
	Body controls.Switch `json:"switch"`
}

type ControlSlugInput struct {
	Slug string `path:"slug" doc:"Switch slug (global, camera_<id>, or a custom slug)"`
}

type ControlSetInput struct {
	ControlSlugInput
	Body struct {
		Enabled bool   `json:"enabled" required:"true" doc:"Switch state"`
		Source  string `json:"source,omitempty" doc:"Who flipped the switch (console, API, ...); unknown values read as API"`
	}
}

type ControlCreateInput struct {
	Body struct {
		Name   string          `json:"name" required:"true" doc:"Display name"`
		Slug   string          `json:"slug" required:"true" doc:"URL-safe slug ([a-z0-9_], 1-64 chars; 'global' and 'camera_*' are reserved)"`
		Target controls.Target `json:"target" required:"true" doc:"What the switch controls: {kind: camera|all|channel|instant|scheduled, id: camera id / '' / provider#index}"`
	}
}

type ControlRenameInput struct {
	ControlSlugInput
	Body struct {
		Name string `json:"name" required:"true" doc:"New display name"`
	}
}

type ControlHomeKitHiddenInput struct {
	ControlSlugInput
	Body struct {
		Hidden bool `json:"hidden" required:"true" doc:"Hide this switch from HomeKit (console and MQTT keep controlling it; the aid is kept, so unhiding restores the same accessory)"`
	}
}

type ControlsMQTTOutput struct {
	Body struct {
		Enabled         bool   `json:"mqtt_enabled"`
		Connected       bool   `json:"connected"`
		TopicPrefix     string `json:"topic_prefix"`
		AvailableTopic  string `json:"available_topic"`
		StateTopic      string `json:"state_topic"`
		SetTopic        string `json:"set_topic"`
		SceneStateTopic string `json:"scene_state_topic"`
		SceneSetTopic   string `json:"scene_set_topic"`
		SensorTopic     string `json:"sensor_motion_topic"`
		BrokerConnected bool   `json:"broker_connected"`
	}
}

type ControlsDemoInput struct {
	Body struct {
		Slug    string `json:"slug" required:"true" doc:"Switch slug to command"`
		Enabled bool   `json:"enabled" required:"true" doc:"State to publish to the set topic"`
	}
}

type ControlsDemoOutput struct {
	Body struct {
		Published bool   `json:"published"`
		Slug      string `json:"slug"`
		Enabled   bool   `json:"enabled"`
		Topic     string `json:"topic"`
	}
}

// GetControls lists every control switch: the built-in global switch, one
// per camera seen so far, and user-defined switches.
func GetControls(ctx context.Context, input *struct{}) (*ControlsListOutput, error) {
	log.Trace().Str("uri", V1_PREFIX+"/controls").Str("method", "GET").Msg("Received API request")
	resp := &ControlsListOutput{}
	resp.Body.Switches = controls.ListSwitches()
	return resp, nil
}

// GetControl returns one switch by slug.
func GetControl(ctx context.Context, input *ControlSlugInput) (*ControlOutput, error) {
	sw, ok := controls.GetSwitch(input.Slug)
	if !ok {
		return nil, huma.Error404NotFound("unknown switch " + input.Slug)
	}
	return &ControlOutput{Body: sw}, nil
}

// PostControls creates a user-defined switch.
func PostControls(ctx context.Context, input *ControlCreateInput) (*ControlOutput, error) {
	sw, err := controls.CreateSwitch(input.Body.Name, input.Body.Slug, input.Body.Target)
	if err != nil {
		return nil, huma.Error422UnprocessableEntity(err.Error())
	}
	return &ControlOutput{Body: sw}, nil
}

// PostControlSet flips one switch. The source is recorded on the switch
// (last_command_source); the console passes "console" (legacy "控制台" is
// still accepted and normalised), direct API callers
// omit it and read as "API". Every flip fans out to MQTT (retained state
// echo) and HomeKit (accessory push) from the store.
func PostControlSet(ctx context.Context, input *ControlSetInput) (*ControlOutput, error) {
	sw, err := controls.SetSwitch(input.Slug, input.Body.Enabled, input.Body.Source)
	if err != nil {
		return nil, huma.Error404NotFound(err.Error())
	}
	return &ControlOutput{Body: sw}, nil
}

// DeleteControl removes a user-defined or per-camera switch. The global
// switch cannot be deleted. The MQTT transport clears the switch's
// retained state and unsubscribes its set topic via the store listener;
// the HomeKit transport removes the accessory live the same way.
func DeleteControl(ctx context.Context, input *ControlSlugInput) (*ControlOutput, error) {
	sw, err := controls.DeleteSwitch(input.Slug)
	if err != nil {
		return nil, huma.Error422UnprocessableEntity(err.Error())
	}
	return &ControlOutput{Body: sw}, nil
}

// PostControlRename changes a custom switch's display name. The slug never
// changes, so MQTT topics and the HomeKit accessory identity are stable.
// The rename is pushed to the HomeKit accessory live by the store listener
// (v0.1.4); iOS may still cache the old name, and the console says so.
func PostControlRename(ctx context.Context, input *ControlRenameInput) (*ControlOutput, error) {
	sw, err := controls.RenameSwitch(input.Slug, input.Body.Name)
	if err != nil {
		return nil, huma.Error422UnprocessableEntity(err.Error())
	}
	return &ControlOutput{Body: sw}, nil
}

// PostControlHomeKitHidden hides or shows one switch in HomeKit (v0.1.9).
// Every switch type may be hidden, including the global switch. Hiding
// removes the HomeKit accessory live; unhiding re-adds it with the same
// aid. MQTT topics and console control are unaffected.
func PostControlHomeKitHidden(ctx context.Context, input *ControlHomeKitHiddenInput) (*ControlOutput, error) {
	sw, err := controls.SetHomeKitHidden(input.Slug, input.Body.Hidden)
	if err != nil {
		return nil, huma.Error404NotFound(err.Error())
	}
	return &ControlOutput{Body: sw}, nil
}

type ControlScheduleInput struct {
	ControlSlugInput
	Body struct {
		Rules []controls.ScheduleRule `json:"rules" required:"true" doc:"Timed rules replacing the switch's schedule (empty clears it): [{days:[0=Sunday..6=Saturday], time:\"HH:MM\" local, on:bool}]; at most 14"`
	}
}

// PutControlSchedule replaces one switch's timed schedule (v0.2.0
// WS-C). The state is not flipped immediately; the next rule
// occurrence applies through the normal flip path (source 定时计划）.
func PutControlSchedule(ctx context.Context, input *ControlScheduleInput) (*ControlOutput, error) {
	if _, ok := controls.GetSwitch(input.Slug); !ok {
		return nil, huma.Error404NotFound("unknown switch " + input.Slug)
	}
	sw, err := controls.SetSwitchSchedule(input.Slug, input.Body.Rules)
	if err != nil {
		return nil, huma.Error422UnprocessableEntity(err.Error())
	}
	return &ControlOutput{Body: sw}, nil
}

type ScenesListOutput struct {
	Body struct {
		Scenes []controls.Scene `json:"scenes"`
	}
}

type SceneOutput struct {
	Body controls.Scene `json:"scene"`
}

type SceneSlugInput struct {
	Slug string `path:"slug" doc:"Scene slug"`
}

type SceneCreateInput struct {
	Body struct {
		Name           string                 `json:"name" required:"true" doc:"Display name (e.g. 离家）"`
		Slug           string                 `json:"slug" required:"true" doc:"URL-safe slug ([a-z0-9_], 1-64 chars)"`
		Actions        []controls.SceneAction `json:"actions" required:"true" doc:"Member switches: [{slug, on}]; at least one, no duplicates"`
		FrigateProfile string                 `json:"frigate_profile,omitempty" doc:"Frigate profile to activate with the scene; empty leaves it untouched, none deactivates"`
	}
}

type SceneUpdateInput struct {
	SceneSlugInput
	Body struct {
		Name           string                 `json:"name" required:"true" doc:"Display name"`
		Actions        []controls.SceneAction `json:"actions" required:"true" doc:"Member switches: [{slug, on}]"`
		FrigateProfile *string                `json:"frigate_profile,omitempty" doc:"Frigate profile binding; absent preserves it, empty clears it, none deactivates on activation"`
	}
}

type SceneActivateInput struct {
	SceneSlugInput
	Body struct {
		Source string `json:"source,omitempty" doc:"Who activated the scene (console, API, ...); member flips record 场景"`
	}
}

// GetScenes lists every scene with its reflective active state.
func GetScenes(ctx context.Context, input *struct{}) (*ScenesListOutput, error) {
	resp := &ScenesListOutput{}
	resp.Body.Scenes = controls.ListScenes()
	return resp, nil
}

// PostScenes creates a scene.
func PostScenes(ctx context.Context, input *SceneCreateInput) (*SceneOutput, error) {
	sc, err := controls.CreateSceneWithProfile(input.Body.Name, input.Body.Slug, input.Body.Actions, input.Body.FrigateProfile)
	if err != nil {
		return nil, huma.Error422UnprocessableEntity(err.Error())
	}
	return &SceneOutput{Body: sc}, nil
}

// PutScene replaces a scene's name and actions.
func PutScene(ctx context.Context, input *SceneUpdateInput) (*SceneOutput, error) {
	if _, ok := controls.GetScene(input.Slug); !ok {
		return nil, huma.Error404NotFound("unknown scene " + input.Slug)
	}
	var sc controls.Scene
	var err error
	if input.Body.FrigateProfile != nil {
		sc, err = controls.UpdateSceneWithProfile(input.Slug, input.Body.Name, input.Body.Actions, *input.Body.FrigateProfile)
	} else {
		sc, err = controls.UpdateScene(input.Slug, input.Body.Name, input.Body.Actions)
	}
	if err != nil {
		return nil, huma.Error422UnprocessableEntity(err.Error())
	}
	return &SceneOutput{Body: sc}, nil
}

// DeleteScene removes a scene (member switches untouched).
func DeleteScene(ctx context.Context, input *SceneSlugInput) (*SceneOutput, error) {
	sc, err := controls.DeleteScene(input.Slug)
	if err != nil {
		return nil, huma.Error404NotFound(err.Error())
	}
	return &SceneOutput{Body: sc}, nil
}

// PostSceneActivate applies every scene action through the normal flip
// path (MQTT/HomeKit fan-out per member, source 场景）.
func PostSceneActivate(ctx context.Context, input *SceneActivateInput) (*SceneOutput, error) {
	sc, err := controls.ActivateScene(input.Slug, input.Body.Source)
	if err != nil {
		return nil, huma.Error404NotFound(err.Error())
	}
	return &SceneOutput{Body: sc}, nil
}

// PostSceneHomeKitHidden hides or shows one scene in HomeKit.
func PostSceneHomeKitHidden(ctx context.Context, input *struct {
	SceneSlugInput
	Body struct {
		Hidden bool `json:"hidden" required:"true" doc:"Hide this scene from HomeKit (aid kept; MQTT and console unaffected)"`
	}
}) (*SceneOutput, error) {
	sc, err := controls.SetSceneHomeKitHidden(input.Slug, input.Body.Hidden)
	if err != nil {
		return nil, huma.Error404NotFound(err.Error())
	}
	return &SceneOutput{Body: sc}, nil
}

type SensorsListOutput struct {
	Body struct {
		Sensors      []controls.MotionSensor `json:"sensors"`
		ResetSeconds int                     `json:"reset_seconds"`
	}
}

type SensorOutput struct {
	Body controls.MotionSensor `json:"sensor"`
}

type SensorCameraInput struct {
	Camera string `path:"camera" doc:"Frigate camera id"`
}

// GetSensors lists every known camera's motion sensor (opt-in state,
// live motion, last trigger) plus the global auto-reset period.
func GetSensors(ctx context.Context, input *struct{}) (*SensorsListOutput, error) {
	resp := &SensorsListOutput{}
	resp.Body.Sensors = controls.ListSensors()
	resp.Body.ResetSeconds = controls.MotionResetSeconds()
	return resp, nil
}

// PostSensorEnabled flips one camera's motion-sensor opt-in. Enabling
// adds the HomeKit MotionSensor accessory and the retained MQTT
// motion topic; disabling removes both (the aid is kept).
func PostSensorEnabled(ctx context.Context, input *struct {
	SensorCameraInput
	Body struct {
		Enabled bool `json:"enabled" required:"true" doc:"Expose this camera as a HomeKit motion sensor + MQTT motion topic"`
	}
}) (*SensorOutput, error) {
	sensor, err := controls.SetSensorEnabled(input.Camera, input.Body.Enabled)
	if err != nil {
		return nil, huma.Error422UnprocessableEntity(err.Error())
	}
	return &SensorOutput{Body: sensor}, nil
}

// PostSensorHomeKitHidden hides or shows one sensor in HomeKit (aid
// kept; MQTT and console unaffected).
func PostSensorHomeKitHidden(ctx context.Context, input *struct {
	SensorCameraInput
	Body struct {
		Hidden bool `json:"hidden" required:"true" doc:"Hide this sensor from HomeKit (aid kept; MQTT and console unaffected)"`
	}
}) (*SensorOutput, error) {
	sensor, err := controls.SetSensorHomeKitHidden(input.Camera, input.Body.Hidden)
	if err != nil {
		return nil, huma.Error404NotFound(err.Error())
	}
	return &SensorOutput{Body: sensor}, nil
}

// PutSensorReset sets the global motion auto-reset quiet period.
func PutSensorReset(ctx context.Context, input *struct {
	Body struct {
		Seconds int `json:"seconds" required:"true" doc:"Seconds without a new detection before a sensor resets to no-motion (1-3600, default 60)"`
	}
}) (*SensorsListOutput, error) {
	if err := controls.SetMotionResetSeconds(input.Body.Seconds); err != nil {
		return nil, huma.Error422UnprocessableEntity(err.Error())
	}
	return GetSensors(ctx, &struct{}{})
}

// GetControlsMQTT reports the generic MQTT transport: whether it is
// enabled (needs frigate.mqtt enabled), whether the shared client is
// connected, and the topic shapes in use.
func GetControlsMQTT(ctx context.Context, input *struct{}) (*ControlsMQTTOutput, error) {
	enabled, connected, prefix := events.ControlMQTTStatus()
	resp := &ControlsMQTTOutput{}
	resp.Body.Enabled = enabled
	resp.Body.Connected = connected
	resp.Body.BrokerConnected = connected
	resp.Body.TopicPrefix = prefix
	resp.Body.AvailableTopic = prefix + "/available"
	resp.Body.StateTopic = prefix + "/switch/<slug>/state"
	resp.Body.SetTopic = prefix + "/switch/<slug>/set"
	resp.Body.SceneStateTopic = prefix + "/scene/<slug>/state"
	resp.Body.SceneSetTopic = prefix + "/scene/<slug>/set"
	resp.Body.SensorTopic = prefix + "/sensor/<camera>/motion"
	return resp, nil
}

// HomeKitStatusOutput is the HAP bridge status as a JSON body. The status
// must ride in Body: a bare *homekit.BridgeStatus return would make huma
// treat the fields as response headers and answer 204 No Content.
type HomeKitStatusOutput struct {
	Body homekit.BridgeStatus
}

// GetControlsHomeKit reports the embedded HAP bridge (status fields per
// the v0.1.4 plan §4, incl. the live sync state).
func GetControlsHomeKit(ctx context.Context, input *struct{}) (*HomeKitStatusOutput, error) {
	if HomeKitService == nil {
		return nil, huma.Error503ServiceUnavailable("HomeKit bridge is not running")
	}
	return &HomeKitStatusOutput{Body: HomeKitService.Status()}, nil
}

// PostHomeKitRestart manually restarts the HAP server (the v0.1.4 manual
// fallback; create/delete/rename sync live and do not need it). Pairing is
// unaffected; accessories are rebuilt fresh from the switch store.
func PostHomeKitRestart(ctx context.Context, input *struct{}) (*HomeKitStatusOutput, error) {
	if HomeKitService == nil {
		return nil, huma.Error503ServiceUnavailable("HomeKit bridge is not running")
	}
	if err := HomeKitService.Restart(); err != nil {
		return nil, huma.Error500InternalServerError(err.Error())
	}
	return &HomeKitStatusOutput{Body: HomeKitService.Status()}, nil
}

// PostHomeKitResync reconciles the running bridge with the switch store:
// missing accessories are added live, stale ones removed, states
// re-pushed, and the config version bumped. Per-row failures surface in
// the switches' hk_sync fields and the bridge sync state, not as a 500.
func PostHomeKitResync(ctx context.Context, input *struct{}) (*HomeKitStatusOutput, error) {
	if HomeKitService == nil {
		return nil, huma.Error503ServiceUnavailable("HomeKit bridge is not running")
	}
	if err := HomeKitService.Resync(); err != nil {
		return nil, huma.Error500InternalServerError(err.Error())
	}
	return &HomeKitStatusOutput{Body: HomeKitService.Status()}, nil
}

// PostHomeKitForgetPairings deletes every iPhone pairing and restarts the
// bridge. The bridge identity (PIN/SetupId) is unchanged.
func PostHomeKitForgetPairings(ctx context.Context, input *struct{}) (*HomeKitStatusOutput, error) {
	if HomeKitService == nil {
		return nil, huma.Error503ServiceUnavailable("HomeKit bridge is not running")
	}
	if err := HomeKitService.ForgetPairings(); err != nil {
		return nil, huma.Error500InternalServerError(err.Error())
	}
	return &HomeKitStatusOutput{Body: HomeKitService.Status()}, nil
}

// PostHomeKitResetIdentity deletes the bridge identity and all pairings,
// generates a fresh PIN/SetupId and restarts. Every iPhone must pair again
// with the new setup code.
func PostHomeKitResetIdentity(ctx context.Context, input *struct{}) (*HomeKitStatusOutput, error) {
	if HomeKitService == nil {
		return nil, huma.Error503ServiceUnavailable("HomeKit bridge is not running")
	}
	if err := HomeKitService.ResetIdentity(); err != nil {
		return nil, huma.Error500InternalServerError(err.Error())
	}
	return &HomeKitStatusOutput{Body: HomeKitService.Status()}, nil
}

// PostControlsDemo publishes a set command to the broker through the same
// path any real MQTT client uses (non-retained). The broker delivers it
// back through the subscription, so the console demo verifies the whole
// round trip: publish -> set -> state echo. The switch's last_command_source
// reads "模拟 MQTT".
func PostControlsDemo(ctx context.Context, input *ControlsDemoInput) (*ControlsDemoOutput, error) {
	if _, ok := controls.GetSwitch(input.Body.Slug); !ok {
		return nil, huma.Error404NotFound("unknown switch " + input.Body.Slug)
	}
	if err := events.PublishSet(input.Body.Slug, input.Body.Enabled); err != nil {
		return nil, huma.Error422UnprocessableEntity(err.Error())
	}
	resp := &ControlsDemoOutput{}
	resp.Body.Published = true
	resp.Body.Slug = input.Body.Slug
	resp.Body.Enabled = input.Body.Enabled
	resp.Body.Topic = config.ConfigData.Alerts.Controls.TopicPrefixOrDefault() + "/switch/" + input.Body.Slug + "/set"
	return resp, nil
}

// GetHomeKitQR serves the pairing QR code as a PNG. Plain handler, not
// huma: huma has no binary body type. Registered on the raw mux.
func GetHomeKitQR(w http.ResponseWriter, r *http.Request) {
	if HomeKitService == nil {
		http.Error(w, "HomeKit bridge is not running", http.StatusServiceUnavailable)
		return
	}
	png, err := qrcode.Encode(HomeKitService.Status().SetupURI, qrcode.Medium, 256)
	if err != nil {
		http.Error(w, "unable to render QR code: "+err.Error(), http.StatusInternalServerError)
		return
	}
	w.Header().Set("Content-Type", "image/png")
	w.Header().Set("Cache-Control", "no-store")
	_, _ = w.Write(png)
}
