package apiv1

import (
	"context"
	"time"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
	"github.com/rs/zerolog/log"
)

type StatusOutput struct {
	Body struct {
		Status models.Status `json:"status"`
	}
}

// GetStatus returns current app component statuses
func GetStatus(ctx context.Context, input *struct{}) (*StatusOutput, error) {
	log.Trace().
		Str("uri", V1_PREFIX+"/status").
		Str("method", "GET").
		Msg("Received API request")

	resp := &StatusOutput{}
	resp.Body.Status = config.Internal.Status
	now := time.Now()
	zone, offset := now.Zone()
	resp.Body.Status.ServerTime = now
	resp.Body.Status.ServerTimezone = now.Location().String()
	if resp.Body.Status.ServerTimezone == "Local" {
		resp.Body.Status.ServerTimezone = zone
	}
	resp.Body.Status.ServerTZOffsetMinutes = offset / 60

	log.Trace().
		Str("uri", V1_PREFIX+"/status").
		Interface("response_json", resp.Body).
		Msg("Sent API response")

	return resp, nil
}
