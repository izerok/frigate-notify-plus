package apiv1

import (
	"context"
	"encoding/json"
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

type ReplayPreviewInput struct {
	Body struct {
		Config config.Config `json:"config"`
		Days   int           `json:"days,omitempty" doc:"Trailing window in days (1-30, default 7)"`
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
	proposed := input.Body.Config
	if errs := proposed.Validate(); len(errs) > 0 {
		return nil, huma.NewError(422, "proposed config is invalid, preview not run: "+joinErrs(errs))
	}
	resp := &ReplayPreviewOutput{}
	resp.Body.Preview = notifier.ReplayPreviewFor(proposed, input.Body.Days, time.Now())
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
	resp.Body.Preview = notifier.ReplayPreviewFor(patched, input.Body.Days, time.Now())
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
