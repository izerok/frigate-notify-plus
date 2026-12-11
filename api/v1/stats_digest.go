package apiv1

import (
	"context"

	"github.com/izerok/frigate-notify-plus/notifier"
	"github.com/rs/zerolog/log"
)

type StatsDigestPreviewOutput struct {
	Body struct {
		Text string `json:"text"`
	}
}

// PreviewStatsDigest returns the statistics digest text for the configured
// frequency without sending it (console preview).
func PreviewStatsDigest(ctx context.Context, input *struct{}) (*StatsDigestPreviewOutput, error) {
	log.Trace().
		Str("uri", V1_PREFIX+"/stats_digest/preview").
		Str("method", "POST").
		Msg("Received API request")
	resp := &StatsDigestPreviewOutput{}
	resp.Body.Text = notifier.PreviewStatsDigest()
	return resp, nil
}

type StatsDigestRunOutput struct {
	Body struct {
		Providers []string `json:"providers"`
	}
}

// RunStatsDigest sends the statistics digest now, through the scheduled
// summary path (scheduled-kind switches and the hourly cap apply; the
// outcome is recorded in history either way).
func RunStatsDigest(ctx context.Context, input *struct{}) (*StatsDigestRunOutput, error) {
	log.Trace().
		Str("uri", V1_PREFIX+"/stats_digest/run").
		Str("method", "POST").
		Msg("Received API request")
	resp := &StatsDigestRunOutput{}
	resp.Body.Providers = notifier.RunStatsDigest()
	if resp.Body.Providers == nil {
		resp.Body.Providers = []string{}
	}
	return resp, nil
}
