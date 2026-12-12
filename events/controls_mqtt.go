// Control switches over MQTT (the generic, broker-agnostic contract).
//
// Topics, all under the configured prefix (default "frigate-notify-plus"):
//   - <prefix>/switch/<slug>/state  retained, QoS 1, payload ON|OFF
//   - <prefix>/switch/<slug>/set    never retained, QoS 1, payload ON|OFF
//   - <prefix>/scene/<slug>/state   retained, QoS 1, payload ON|OFF
//     (reflective: ON exactly when every scene action matches)
//   - <prefix>/scene/<slug>/set     never retained, QoS 1, payload ON
//     activates the scene; OFF is ignored (no defined inverse) and the
//     reflective state is re-published
//   - <prefix>/sensor/<camera>/motion retained, QoS 1, payload ON|OFF
//     (motion sensor state; only while the sensor is enabled —
//     disabling or deleting the sensor clears the retained state)
//   - <prefix>/available            retained, QoS 1, payload online|offline (LWT)
//
// Iron rules (plan §3.2): state is retained, commands are never retained;
// set and state are separate topics; a set is only ever answered by a state
// echo — never by writing the set topic back; payloads are absolute ON/OFF,
// never TOGGLE; empty payloads on set are ignored; offline commands are
// lost (no persistent session on set topics). The client is the existing
// frigate.mqtt connection (same ClientID): a second connection would kick
// the first off the broker. paho does not re-subscribe after a reconnect,
// so connectHandler republishes the birth message, every state and
// re-subscribes on every (re)connect.
package events

import (
	"errors"
	"strings"

	mqtt "github.com/eclipse/paho.mqtt.golang"
	"github.com/rs/zerolog/log"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/controls"
)

var (
	errControlsMQTTDisabled     = errors.New("control switches over MQTT are disabled (enable frigate.mqtt and alerts.controls.mqtt_enabled)")
	errControlsMQTTDisconnected = errors.New("MQTT client is not connected")
)

func controlsMQTTEnabled() bool {
	return config.ConfigData.Frigate.MQTT.Enabled && config.ConfigData.Alerts.Controls.MQTTEnabled()
}

func controlsPrefix() string {
	return config.ConfigData.Alerts.Controls.TopicPrefixOrDefault()
}

func stateTopic(slug string) string {
	return controlsPrefix() + "/switch/" + slug + "/state"
}

func setTopic(slug string) string {
	return controlsPrefix() + "/switch/" + slug + "/set"
}

func sceneStateTopic(slug string) string {
	return controlsPrefix() + "/scene/" + slug + "/state"
}

func sceneSetTopic(slug string) string {
	return controlsPrefix() + "/scene/" + slug + "/set"
}

func sensorMotionTopic(camera string) string {
	return controlsPrefix() + "/sensor/" + camera + "/motion"
}

func availabilityTopic() string {
	return controlsPrefix() + "/available"
}

// onControlsConnected runs inside connectHandler on every (re)connect:
// publish the birth message, republish every switch state (retained) and
// re-subscribe to every set topic.
func onControlsConnected(c mqtt.Client) {
	if !controlsMQTTEnabled() {
		return
	}
	c.Publish(availabilityTopic(), 1, true, "online")
	for _, sw := range controls.ListSwitches() {
		publishState(c, sw)
		subscribeSet(c, sw.Slug)
	}
	for _, sc := range controls.ListScenes() {
		publishSceneState(c, sc)
		subscribeSceneSet(c, sc.Slug)
	}
	for _, sensor := range controls.ListSensors() {
		if sensor.Enabled {
			publishSensorState(c, sensor)
		}
	}
}

// publishSensorState publishes one motion sensor's state (retained).
func publishSensorState(c mqtt.Client, sensor controls.MotionSensor) {
	payload := "OFF"
	if sensor.Motion {
		payload = "ON"
	}
	c.Publish(sensorMotionTopic(sensor.Camera), 1, true, payload)
}

// onSensorChanged fans a motion-sensor change out to MQTT: motion
// flips and enable publish the retained state; disable/delete clear
// it (empty retained payload) so consumers do not keep a stale ON.
// Hide/show is HomeKit-only; the state is republished.
func onSensorChanged(sensor controls.MotionSensor, kind controls.ChangeKind) {
	if !controlsMQTTEnabled() || client == nil || !client.IsConnected() {
		return
	}
	if cur, ok := controls.GetSensor(sensor.Camera); ok && cur.Enabled {
		publishSensorState(client, cur)
	} else {
		client.Publish(sensorMotionTopic(sensor.Camera), 1, true, "")
	}
}

// publishSceneState publishes one scene's reflective state (retained).
func publishSceneState(c mqtt.Client, sc controls.Scene) {
	payload := "OFF"
	if sc.Active {
		payload = "ON"
	}
	c.Publish(sceneStateTopic(sc.Slug), 1, true, payload)
}

// publishAllSceneStates re-publishes every scene's reflective state.
// Called after any switch flip: a member flip can change a scene's
// reflective state, and retained re-publish is idempotent and cheap
// (scenes are few).
func publishAllSceneStates(c mqtt.Client) {
	for _, sc := range controls.ListScenes() {
		publishSceneState(c, sc)
	}
}

func subscribeSceneSet(c mqtt.Client, slug string) {
	if token := c.Subscribe(sceneSetTopic(slug), 1, onSceneSetMessage); token.Wait() && token.Error() != nil {
		log.Warn().Err(token.Error()).Str("topic", sceneSetTopic(slug)).Msg("Unable to subscribe to scene set topic")
	}
}

// onSceneSetMessage handles an inbound scene command: ON activates the
// scene (member flips echo on their own switch topics, and the scene
// state follows reflectively); OFF has no defined inverse and is
// answered by re-publishing the reflective state. Empty/unknown
// payloads are ignored, same contract as switch set.
func onSceneSetMessage(_ mqtt.Client, msg mqtt.Message) {
	topic := msg.Topic()
	prefix := controlsPrefix() + "/scene/"
	if !strings.HasPrefix(topic, prefix) || !strings.HasSuffix(topic, "/set") {
		return
	}
	slug := strings.TrimSuffix(strings.TrimPrefix(topic, prefix), "/set")
	payload := strings.TrimSpace(string(msg.Payload()))
	if payload == "" {
		return
	}
	switch payload {
	case "ON":
		if _, err := controls.ActivateScene(slug, controls.SourceMQTT); err != nil {
			log.Warn().Err(err).Str("topic", topic).Msg("Ignoring scene set for unknown scene")
		}
	case "OFF":
		if sc, ok := controls.GetScene(slug); ok && client != nil && client.IsConnected() {
			publishSceneState(client, sc)
		}
	default:
		log.Warn().Str("topic", topic).Str("payload", payload).Msg("Ignoring scene set with unknown payload (want ON)")
	}
}

// onSceneChanged fans a scene structure change out to MQTT: a created
// or updated scene gets its reflective state published and its set
// topic subscribed; a deleted scene has its retained state cleared
// and its subscription dropped. Hide/show is HomeKit-only; the state
// is republished so consumers see the scene is still there.
func onSceneChanged(sc controls.Scene, kind controls.ChangeKind, source string) {
	if !controlsMQTTEnabled() || client == nil || !client.IsConnected() {
		return
	}
	if cur, ok := controls.GetScene(sc.Slug); ok {
		publishSceneState(client, cur)
		subscribeSceneSet(client, sc.Slug)
	} else {
		client.Publish(sceneStateTopic(sc.Slug), 1, true, "")
		client.Unsubscribe(sceneSetTopic(sc.Slug))
	}
}

// publishState publishes one switch's state (retained, QoS 1). Callers must
// hold no store lock; the publish is best-effort and returns immediately.
func publishState(c mqtt.Client, sw controls.Switch) {
	payload := "OFF"
	if sw.Enabled {
		payload = "ON"
	}
	c.Publish(stateTopic(sw.Slug), 1, true, payload)
}

// subscribeSet subscribes to one switch's set topic (QoS 1).
func subscribeSet(c mqtt.Client, slug string) {
	if token := c.Subscribe(setTopic(slug), 1, onControlSetMessage); token.Wait() && token.Error() != nil {
		log.Warn().Err(token.Error()).Str("topic", setTopic(slug)).Msg("Unable to subscribe to switch set topic")
	}
}

// onControlSetMessage handles an inbound set command. The contract is
// strict: only the exact payloads ON and OFF act; empty payloads (the
// retained-state delete marker) and anything else are ignored. A set for an
// unknown slug is logged and ignored. Every accepted set is echoed back as
// retained state by the change listener, never by writing the set topic.
func onControlSetMessage(_ mqtt.Client, msg mqtt.Message) {
	topic := msg.Topic()
	prefix := controlsPrefix() + "/switch/"
	if !strings.HasPrefix(topic, prefix) || !strings.HasSuffix(topic, "/set") {
		return
	}
	slug := strings.TrimSuffix(strings.TrimPrefix(topic, prefix), "/set")
	payload := strings.TrimSpace(string(msg.Payload()))
	if payload == "" {
		return
	}
	var enabled bool
	switch payload {
	case "ON":
		enabled = true
	case "OFF":
		enabled = false
	default:
		log.Warn().Str("topic", topic).Str("payload", payload).Msg("Ignoring switch set with unknown payload (want ON or OFF)")
		return
	}
	if _, err := controls.SetSwitch(slug, enabled, controls.SourceMQTT); err != nil {
		log.Warn().Err(err).Str("topic", topic).Msg("Ignoring switch set for unknown switch")
	}
}

// onSwitchChanged fans a store change out to MQTT. State flips republish
// the switch's retained state; a newly created switch gets its state
// published and its set topic subscribed; a deleted switch has its retained
// state cleared (empty retained payload) and its set topic unsubscribed.
// When the broker is unreachable the change is simply skipped: the next
// (re)connect republishes every state from the store.
func onSwitchChanged(sw controls.Switch, kind controls.ChangeKind, source string) {
	if !controlsMQTTEnabled() || client == nil || !client.IsConnected() {
		return
	}
	switch kind {
	case controls.ChangeState:
		publishState(client, sw)
		// A member flip can change a scene's reflective state.
		publishAllSceneStates(client)
	case controls.ChangeVisibility:
		// Hiding from HomeKit (v0.1.9) does not touch MQTT: republish
		// the retained state so consumers see the switch is still
		// there and still controllable.
		if _, ok := controls.GetSwitch(sw.Slug); ok {
			publishState(client, sw)
		}
	case controls.ChangeStructure:
		if _, ok := controls.GetSwitch(sw.Slug); ok {
			publishState(client, sw)
			subscribeSet(client, sw.Slug)
		} else {
			// Deleted: clear the retained state and drop the subscription.
			client.Publish(stateTopic(sw.Slug), 1, true, "")
			client.Unsubscribe(setTopic(sw.Slug))
		}
	}
}

// PublishSet publishes a set command to the broker (non-retained, QoS 1).
// The console demo uses it: the broker delivers the command back through
// the subscription, so the demo exercises the same path as any real MQTT
// client. Returns an error when the controls transport is not running.
func PublishSet(slug string, enabled bool) error {
	if !controlsMQTTEnabled() {
		return errControlsMQTTDisabled
	}
	if client == nil || !client.IsConnected() {
		return errControlsMQTTDisconnected
	}
	payload := "OFF"
	if enabled {
		payload = "ON"
	}
	token := client.Publish(setTopic(slug), 1, false, payload)
	token.Wait()
	return token.Error()
}

// PublishControlsOffline publishes a retained "offline" to the
// availability topic for a graceful shutdown. A paho graceful disconnect
// does not fire the last-will, so the explicit message is what tells
// consumers the bridge went away cleanly; an abnormal disconnect is
// covered by the Will instead.
func PublishControlsOffline() {
	if !controlsMQTTEnabled() || client == nil || !client.IsConnected() {
		return
	}
	client.Publish(availabilityTopic(), 1, true, "offline")
}

// ControlMQTTStatus reports the controls MQTT transport for the API: whether
// the transport is enabled at all (needs frigate.mqtt enabled), whether the
// shared client is currently connected, and the topic prefix in use.
func ControlMQTTStatus() (enabled bool, connected bool, prefix string) {
	enabled = controlsMQTTEnabled()
	prefix = controlsPrefix()
	if client != nil && client.IsConnected() {
		connected = true
	}
	return enabled, connected, prefix
}

// InitControlsMQTT registers the switch-store fan-out to MQTT. Called once
// from main after the switch store is loaded and before the API server
// starts serving, so no switch change can happen before the transports are
// listening.
func InitControlsMQTT() {
	controls.RegisterChangeListener(onSwitchChanged)
	controls.RegisterSceneListener(onSceneChanged)
	controls.RegisterSensorListener(onSensorChanged)
	InitSignals()
}
