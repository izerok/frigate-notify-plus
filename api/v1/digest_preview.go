package apiv1

import (
	"context"
	"fmt"

	"github.com/danielgtaylor/huma/v2"
	"github.com/rs/zerolog/log"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
	"github.com/izerok/frigate-notify-plus/notifier"
)

// DigestPreviewInput previews one scheduled GenAI digest (v0.4.0
// digest 2.0): the real generation chain runs, nothing is sent.
type DigestPreviewInput struct {
	Body struct {
		Index int    `json:"index" doc:"Index of the schedule in alerts.general.genai.schedules"`
		Lang  string `json:"lang,omitempty" doc:"Console UI language for the preview text (zh or en); empty uses the configured notification language"`
	}
}

type DigestPreviewOutput struct {
	Body notifier.DigestPreview
}

// PreviewDigest generates the digest for the schedule at index without
// sending it, returning the text, which fallback rung produced it
// (chat|summarize|stats|list), the window and the ledger facts behind
// it. It really calls Frigate's GenAI; repeats within 30 seconds for
// the same schedule return the cached preview (cached=true).
func PreviewDigest(ctx context.Context, input *DigestPreviewInput) (*DigestPreviewOutput, error) {
	log.Trace().
		Str("uri", V1_PREFIX+"/digest/preview").
		Str("method", "POST").
		Msg("Received API request")

	schedules := config.ConfigData.Alerts.General.GenAI.Schedules
	if input.Body.Index < 0 || input.Body.Index >= len(schedules) {
		return nil, huma.Error422UnprocessableEntity(fmt.Sprintf("no GenAI schedule at index %d", input.Body.Index))
	}
	if !models.DerefBool(config.ConfigData.Alerts.General.GenAI.Enabled, true) {
		return nil, huma.Error422UnprocessableEntity("GenAI is not enabled")
	}
	preview, err := notifier.PreviewGenAIDigestLang(input.Body.Index, input.Body.Lang)
	if err != nil {
		return nil, huma.Error422UnprocessableEntity(err.Error())
	}
	resp := &DigestPreviewOutput{}
	resp.Body = preview
	return resp, nil
}
