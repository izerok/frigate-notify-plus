package apiv1

import (
	"context"

	"github.com/izerok/frigate-notify-plus/notifier"
	"github.com/rs/zerolog/log"
)

type TelegramButtonsOutput struct {
	Body struct {
		Profiles []notifier.TelegramButtonStatus `json:"profiles"`
	}
}

// GetTelegramButtons reports each Telegram profile's inline-button path
// state (polling / conflict / webhook_conflict / error / not_enabled) so
// the console can show why buttons are or are not answering. A 409 or an
// active webhook means the bot token is consumed elsewhere — that must be
// visible, not just a log line.
func GetTelegramButtons(ctx context.Context, input *struct{}) (*TelegramButtonsOutput, error) {
	log.Trace().
		Str("uri", V1_PREFIX+"/telegram/buttons").
		Str("method", "GET").
		Msg("Received API request")

	resp := &TelegramButtonsOutput{}
	resp.Body.Profiles = notifier.TelegramButtonStatuses()
	if resp.Body.Profiles == nil {
		resp.Body.Profiles = []notifier.TelegramButtonStatus{}
	}
	return resp, nil
}
