package apiv1

import (
	"context"
	"encoding/json"
	"fmt"
	"strconv"
	"strings"
	"time"

	"github.com/danielgtaylor/huma/v2"
	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/notifier"
)

// Rule replay preview endpoints (read-only): judge the retained
// ledger through a proposed config — the unsaved form values, or a
// feedback proposal's patched config — and report what would have
// rung, what would newly be held back (useful marks called out), and
// what cannot be judged from ledger data (the unknown bucket).
// Nothing is saved, sent or applied; approval/save stays a separate
// human action, and a preview failure never blocks either.

// replayFormConfig is the proposed config as the console form sends
// it. The form collects raw field values, so a list field the loaded
// config never set arrives as "" (empty text input) instead of [],
// and an unset quiet-hours bound arrives as "" instead of being
// absent — both fail the strict config schema (array type, HH:MM
// pattern) even though they mean exactly "unset", which is how the
// save path would read them after its own collection. The preview is
// read-only, so its entry point tolerates that form shape: the
// schema stays a permissive object, UnmarshalJSON rewrites only the
// empty-string form artifacts to their unset form, and the handler
// then runs the same Validate() a save runs. Anything actually
// invalid (a non-empty string where a list belongs, a malformed
// quiet time, any Validate() failure) is still refused 422, and
// PUT /config keeps the strict schema untouched.
type replayFormConfig struct {
	config.Config
}

// Schema keeps huma from rejecting the form shape before
// UnmarshalJSON can normalize it; see replayFormConfig.
func (replayFormConfig) Schema(r huma.Registry) *huma.Schema {
	return &huma.Schema{
		Type:        huma.TypeObject,
		Description: "Proposed config, same shape as PUT /config's config; empty-string form artifacts for unset list/quiet fields are read as unset, then the config is validated exactly as a save would be",
	}
}

func (c *replayFormConfig) UnmarshalJSON(data []byte) error {
	var generic any
	if err := json.Unmarshal(data, &generic); err != nil {
		return err
	}
	if err := normalizeFormConfig(generic); err != nil {
		return err
	}
	raw, err := json.Marshal(generic)
	if err != nil {
		return err
	}
	return json.Unmarshal(raw, &c.Config)
}

// formListKeys are config keys whose value is a list; the console
// renders them as comma-separated text inputs, so an unset one
// collects as "" when the loaded config had no such key.
var formListKeys = map[string]bool{
	"action_buttons": true, "allow": true, "block": true,
	"cameras": true, "exclude": true, "labels": true,
	"no_proxy": true, "recipients": true, "states": true,
	"sublabels": true, "tags": true, "triggers": true,
	"types": true, "urls": true, "zones": true,
}

// formMapKeys are config keys whose value is a map, likewise
// collected as "" when unset in the loaded config.
var formMapKeys = map[string]bool{
	"camera_cooldown": true, "headers": true,
	"min_score": true, "params": true,
}

// normalizeFormConfig rewrites empty-string form artifacts in place:
// "" for a list/map key becomes the empty list/map, and an empty
// quiet start/end is dropped (unset). Non-empty values are never
// rewritten, so genuinely invalid input still fails unmarshalling
// or Validate() downstream; a non-empty quiet bound that is not a
// real HH:MM time is refused here, because Validate() only checks
// the global quiet hours while the strict schema pattern also
// covered per-profile filter quiet — the preview must not judge a
// config a save would refuse.
func normalizeFormConfig(v any) error {
	switch node := v.(type) {
	case map[string]any:
		for key, val := range node {
			if s, ok := val.(string); ok && s == "" {
				switch {
				case formListKeys[key]:
					node[key] = []any{}
					continue
				case formMapKeys[key]:
					node[key] = map[string]any{}
					continue
				}
			}
			if key == "quiet" {
				if quiet, ok := val.(map[string]any); ok {
					for _, bound := range []string{"start", "end"} {
						s, ok := quiet[bound].(string)
						if !ok {
							continue
						}
						if s == "" {
							delete(quiet, bound)
						} else if !validQuietBound(s) {
							return fmt.Errorf("quiet %s %q does not match format: 00:00", bound, s)
						}
					}
				}
			}
			if err := normalizeFormConfig(val); err != nil {
				return err
			}
		}
	case []any:
		for _, item := range node {
			if err := normalizeFormConfig(item); err != nil {
				return err
			}
		}
	}
	return nil
}

// validQuietBound reports whether s is a real HH:MM time of day
// (single-digit hour allowed, matching the schema pattern).
func validQuietBound(s string) bool {
	parts := strings.Split(s, ":")
	if len(parts) != 2 || len(parts[0]) < 1 || len(parts[0]) > 2 || len(parts[1]) != 2 {
		return false
	}
	hour, errH := strconv.Atoi(parts[0])
	minute, errM := strconv.Atoi(parts[1])
	return errH == nil && errM == nil && hour >= 0 && hour <= 23 && minute >= 0 && minute <= 59
}

type ReplayPreviewInput struct {
	Body struct {
		Config replayFormConfig `json:"config"`
		Days   int              `json:"days,omitempty" doc:"Trailing window in days (1-30, default 7)"`
	}
}

type ReplayPreviewOutput struct {
	Body struct {
		Preview notifier.ReplayPreview `json:"preview"`
	}
}

// PostReplayPreview replays the ledger through the proposed config
// in the request body. The proposed config is validated the same way
// a save would be, so the preview never judges a config that could
// not be saved; validation also normalizes pointer defaults on the
// copy, exactly as the saved config would read.
func PostReplayPreview(ctx context.Context, input *ReplayPreviewInput) (*ReplayPreviewOutput, error) {
	proposed := input.Body.Config.Config
	if errs := proposed.Validate(); len(errs) > 0 {
		return nil, huma.NewError(422, "proposed config is invalid, preview not run: "+joinErrs(errs))
	}
	resp := &ReplayPreviewOutput{}
	resp.Body.Preview = notifier.ReplayPreviewAgainst(proposed, config.ConfigData, input.Body.Days, time.Now())
	return resp, nil
}

type ProposalPreviewInput struct {
	ID   string `path:"id" doc:"Proposal id from GET /api/v1/feedback/proposals"`
	Body struct {
		Days int `json:"days,omitempty" doc:"Trailing window in days (1-30, default 7)"`
	}
}

type ProposalPreviewOutput struct {
	Body struct {
		ID           string                 `json:"id"`
		PatchSummary string                 `json:"patch_summary_zh"`
		Preview      notifier.ReplayPreview `json:"preview"`
	}
}

// PostProposalPreview replays the ledger through the config as it
// would read AFTER approving this proposal, without applying
// anything. The proposal is recomputed first, so a stale id is
// refused exactly as approve would refuse it.
func PostProposalPreview(ctx context.Context, input *ProposalPreviewInput) (*ProposalPreviewOutput, error) {
	proposal, ok := notifier.FindProposal(input.ID)
	if !ok {
		return nil, huma.NewError(409, "proposal no longer holds (evidence changed or already applied); refresh the list")
	}
	if proposal.Patch == nil {
		return nil, huma.NewError(422, "this proposal is report-only: there is no patch to preview")
	}
	raw, err := json.Marshal(config.ConfigData)
	if err != nil {
		return nil, huma.NewError(500, "cannot copy current config: "+err.Error())
	}
	var patched config.Config
	if err := json.Unmarshal(raw, &patched); err != nil {
		return nil, huma.NewError(500, "cannot copy current config: "+err.Error())
	}
	if err := notifier.ApplyProposalPatch(&patched, proposal); err != nil {
		return nil, huma.NewError(422, err.Error())
	}
	if errs := patched.Validate(); len(errs) > 0 {
		return nil, huma.NewError(422, "patched config is invalid, preview not run: "+joinErrs(errs))
	}
	resp := &ProposalPreviewOutput{}
	resp.Body.ID = proposal.ID
	resp.Body.PatchSummary = proposal.PatchSummaryZh
	resp.Body.Preview = notifier.ReplayPreviewAgainst(patched, config.ConfigData, input.Body.Days, time.Now())
	return resp, nil
}

func joinErrs(errs []string) string {
	out := ""
	for i, e := range errs {
		if i > 0 {
			out += "; "
		}
		out += e
	}
	return out
}
