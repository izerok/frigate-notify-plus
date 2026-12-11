// Control switches over MQTT (the generic, broker-agnostic contract).
//
// Topics, all under the configured prefix (default "frigate-notify-plus"):
//   - <prefix>/switch/<slug>/state  retained, QoS 1, payload ON|OFF
//   - <prefix>/switch/<slug>/set    never retained, QoS 1, payload ON|OFF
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
}
