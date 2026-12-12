package events

// Frigate profile + new-signal MQTT consumption (v0.4.0 WS-D).
//
// Topics (all under frigate.mqtt.topic_prefix, default "frigate"):
//   - {prefix}/profile/state            retained: active profile or "none"
//   - {prefix}/profile/set              publish: profile name or "none"
//   - {prefix}/<camera>/classification/<model>  plain-text state, on change
//   - {prefix}/<camera>/audio/<type>   ON/OFF level (dBFS/rms numeric
//     streams, the "all" aggregate and transcription are not types)
//   - {prefix}/<camera>/audio/transcription    speech text stream
//
// Subscriptions are unconditional (like semantic triggers) so console
// config changes take effect without an MQTT reconnect; the handlers
// check the config per message. With the default config (no signal
// rules, transcription capture off) the only visible effect is the
// profile state in the console and classification states tracked in
// memory — no notifications, no ledger entries.

import (
	"errors"
	"strings"

	"github.com/rs/zerolog/log"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/controls"
	"github.com/izerok/frigate-notify-plus/notifier"
)

func frigateTopicPrefix() string {
	return strings.Trim(config.ConfigData.Frigate.MQTT.TopicPrefix, "/")
}

func profileStateTopic() string { return frigateTopicPrefix() + "/profile/state" }
func profileSetTopic() string   { return frigateTopicPrefix() + "/profile/set" }

// signalTopics are the wildcard subscriptions for D1–D3.
func signalTopics() []string {
	prefix := frigateTopicPrefix()
	return []string{
		profileStateTopic(),
		prefix + "/+/classification/+",
		prefix + "/+/audio/+",
	}
}

// parseSignalTopic splits a topic under the Frigate prefix into its
// remainder segments, or nil when the topic is not under the prefix.
func parseSignalTopic(topic string) []string {
	prefix := frigateTopicPrefix() + "/"
	if !strings.HasPrefix(topic, prefix) {
		return nil
	}
	return strings.Split(strings.TrimPrefix(topic, prefix), "/")
}

var (
	ErrProfileDisabled     = errors.New("frigate profile control is disabled (alerts.profiles.enabled is off)")
	ErrProfileMQTTDisabled = errors.New("MQTT is disabled (enable frigate.mqtt to switch Frigate profiles)")
	ErrProfileDisconnected = errors.New("MQTT client is not connected")
	ErrProfileInvalidName  = errors.New("invalid profile name")
)

// PublishFrigateProfile publishes name ("none" deactivates) to
// {prefix}/profile/set over the existing broker connection. The
// retained profile/state echo confirms the switch; this only
// guarantees the publish reached the broker.
func PublishFrigateProfile(name string) error {
	name = strings.TrimSpace(name)
	if !notifier.ValidProfileName(name) {
		return ErrProfileInvalidName
	}
	if !config.ConfigData.Alerts.Profiles.ProfilesEnabled() {
		return ErrProfileDisabled
	}
	if !config.ConfigData.Frigate.MQTT.Enabled {
		return ErrProfileMQTTDisabled
	}
	if client == nil || !client.IsConnected() {
		return ErrProfileDisconnected
	}
	token := client.Publish(profileSetTopic(), 1, false, name)
	token.Wait()
	if err := token.Error(); err != nil {
		return err
	}
	notifier.NoteProfilePublished(name)
	log.Info().Str("profile", name).Str("topic", profileSetTopic()).
		Msg("Published Frigate profile switch")
	return nil
}

// onSceneActivated publishes the scene's bound Frigate profile, if
// any. A publish failure is logged, not fatal: the switch actions
// already applied, and the reflective scene state stays truthful
// (inactive until the profile echo matches).
func onSceneActivated(sc controls.Scene, source string) {
	if sc.FrigateProfile == "" {
		return
	}
	if err := PublishFrigateProfile(sc.FrigateProfile); err != nil {
		log.Warn().Err(err).Str("scene", sc.Slug).Str("profile", sc.FrigateProfile).
			Msg("Scene Frigate profile publish failed")
	}
}

// InitSignals registers the scene→profile binding and the reflective
// profile provider. Called from InitControlsMQTT (main wires that
// once after the switch store loads).
func InitSignals() {
	controls.RegisterSceneActivateListener(onSceneActivated)
	controls.SetFrigateProfileProvider(notifier.ProfileActive)
}

// handleSignalTopic routes one profile/classification/audio message.
// It reports whether the topic was a signal topic (handled or
// deliberately ignored), so the main handler can fall through to the
// review/event topics otherwise.
func handleSignalTopic(topic string, payload []byte) bool {
	parts := parseSignalTopic(topic)
	switch {
	case len(parts) == 2 && parts[0] == "profile" && parts[1] == "state":
		if config.ConfigData.Alerts.Profiles.ProfilesEnabled() {
			notifier.RecordProfileState(string(payload))
		}
		return true
	case len(parts) == 3 && parts[1] == "classification":
		notifier.HandleClassificationState(parts[0], parts[2], string(payload))
		return true
	case len(parts) == 3 && parts[1] == "audio":
		camera, audioType := parts[0], parts[2]
		switch audioType {
		case "transcription":
			notifier.RecordTranscription(camera, string(payload))
		case "dBFS", "rms", "all", "state", "set":
			// Numeric streams, the aggregate and control suffixes
			// are not audio event types.
		default:
			switch strings.TrimSpace(string(payload)) {
			case "ON":
				notifier.HandleAudioSignal(camera, audioType, true)
			case "OFF":
				notifier.HandleAudioSignal(camera, audioType, false)
			}
		}
		return true
	}
	return false
}
