package apiv1

import (
	"context"
	"time"

	"github.com/izerok/frigate-notify-plus/notifier"
)

// Ledger insights endpoints (read-only derivations): the
// cross-camera storm suggestion (with replay estimate, never
// auto-applied) and per-channel trailing-7-day delivery rates
// with a sample guard. Dismissing the suggestion records a
// cooldown in the data dir; it changes no config.

type InsightsOutput struct {
	Body struct {
		Storm        notifier.StormSuggestion `json:"storm"`
		ChannelRates []notifier.ChannelRate7d `json:"channel_rates_7d"`
	}
}

// GetInsights returns the storm suggestion and 7-day channel rates.
func GetInsights(ctx context.Context, input *struct{}) (*InsightsOutput, error) {
	now := time.Now()
	resp := &InsightsOutput{}
	resp.Body.Storm = notifier.DetectStorm(now)
	resp.Body.ChannelRates = notifier.ChannelRates7d(now)
	if resp.Body.ChannelRates == nil {
		resp.Body.ChannelRates = []notifier.ChannelRate7d{}
	}
	return resp, nil
}

type StormDismissOutput struct {
	Body struct {
		DismissedUntil time.Time `json:"dismissed_until"`
	}
}

// PostStormDismiss silences the storm suggestion for the cooldown.
func PostStormDismiss(ctx context.Context, input *struct{}) (*StormDismissOutput, error) {
	resp := &StormDismissOutput{}
	resp.Body.DismissedUntil = notifier.DismissStormSuggestion(time.Now())
	return resp, nil
}

// PostStormUndismiss clears the dismissal so the suggestion can
// reappear immediately (undo).
func PostStormUndismiss(ctx context.Context, input *struct{}) (*StormDismissOutput, error) {
	notifier.UndismissStormSuggestion()
	return &StormDismissOutput{}, nil
}
