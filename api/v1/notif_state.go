package apiv1

import (
	"context"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/controls"
	"github.com/rs/zerolog/log"
)

type NotifStateInput struct {
	Body struct {
		Enabled bool `json:"enabled" enum:"true,false" doc:"Set state of notifications" required:"true"`
	}
}

type NotifStateOutput struct {
	Body struct {
		Enabled bool `json:"enabled" enum:"true,false" doc:"Frigate-Notify-Plus enabled for notifications" default:"true"`
	}
}

// GetNotifState returns whether app is enabled for sending notifications or not.
// It reads the switch store's global switch (the single source of truth),
// not the legacy in-memory flag.
func GetNotifState(ctx context.Context, input *struct{}) (*NotifStateOutput, error) {
	log.Trace().
		Str("uri", V1_PREFIX+"/notif_state").
		Str("method", "GET").
		Msg("Received API request")

	resp := &NotifStateOutput{}
	resp.Body.Enabled = controls.GlobalEnabled()

	log.Trace().
		Str("uri", V1_PREFIX+"/notif_state").
		Interface("response_json", resp.Body).
		Msg("Sent API response")

	return resp, nil
}

// PostNotifState updates state to enable or disable app notifications.
// It flips the global control switch, so the change persists across
// restarts and fans out to MQTT and HomeKit like any other switch flip.
func PostNotifState(ctx context.Context, input *NotifStateInput) (*NotifStateOutput, error) {
	log.Trace().
		Str("uri", V1_PREFIX+"/notif_state").
		Str("method", "POST").
		Msg("Received API request")

	if _, err := controls.SetSwitch("global", input.Body.Enabled, controls.SourceAPI); err != nil {
		return nil, err
	}

	log.Debug().
		Bool("state", input.Body.Enabled).
		Msg("App state changed via API")

	resp := &NotifStateOutput{}
	resp.Body.Enabled = config.Internal.Status.Notifications.Enabled

	log.Trace().
		Str("uri", V1_PREFIX+"/notif_state").
		//Interface("response_json", resp.Body).
		Msg("Sent API response")

	return resp, nil
}
