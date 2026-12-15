package apiv1

import (
	"context"
	"encoding/json"
	"fmt"
	"os"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/danielgtaylor/huma/v2"
	yml "gopkg.in/yaml.v3"

	"github.com/izerok/frigate-notify-plus/backup"
	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/notifier"
	"github.com/rs/zerolog/log"
)

// Feedback loop endpoints (v0.4.0 WS-B): console marking, the noise
// report, and the proposal list with human-only approve/dismiss.
//
// Approve is the one place a proposal can touch the config, and it is
// deliberately boring: recompute the proposal from current data (a
// stale id is refused), apply its patch to a copy of the live config,
// validate the copy, take a state backup, reload synchronously
// through the same path a config PUT uses, then verify the patch is
// actually live and on disk. Any failure after the backup rolls the
// whole thing back to the previous config and file bytes. There is no
// timer or auto-apply path anywhere: a human clicking approve, having
// read exactly what will change, is the only trigger.

// --- POST /api/v1/feedback ---------------------------------------------

type PostFeedbackInput struct {
	Body struct {
		ReviewID string `json:"review_id" doc:"Review to mark"`
		Verdict  string `json:"verdict" doc:"useful, false_alarm, or empty to revoke the mark"`
	}
}

type PostFeedbackOutput struct {
	Body struct {
		Status   string `json:"status"`
		ReviewID string `json:"review_id"`
		Verdict  string `json:"verdict"`
		Already  bool   `json:"already"`
	}
}

// PostFeedback marks (or revokes) one review's feedback verdict from
// the console. Independent of ack.
func PostFeedback(ctx context.Context, input *PostFeedbackInput) (*PostFeedbackOutput, error) {
	rec, already, err := notifier.MarkFeedback(
		strings.TrimSpace(input.Body.ReviewID), input.Body.Verdict, "console", "")
	if err != nil {
		return nil, huma.NewError(422, err.Error())
	}
	resp := &PostFeedbackOutput{}
	resp.Body.Status = "ok"
	resp.Body.ReviewID = rec.ReviewID
	resp.Body.Verdict = rec.Verdict
	resp.Body.Already = already
	return resp, nil
}

// --- GET /api/v1/feedback/noise ----------------------------------------

type FeedbackNoiseInput struct {
	Window string `query:"window" doc:"Trailing window: Nd (e.g. 14d) or a Go duration (e.g. 336h). Default is alerts.feedback.window_days."`
}

type FeedbackNoiseOutput struct {
	Body notifier.NoiseReport
}

// parseFeedbackWindow accepts "14d" or a Go duration, clamped to
// 1..90 days. Empty means the configured window.
func parseFeedbackWindow(s string) (int, error) {
	s = strings.TrimSpace(s)
	if s == "" {
		return config.ConfigData.Alerts.Feedback.FeedbackWindowDays(), nil
	}
	if strings.HasSuffix(s, "d") {
		n, err := strconv.Atoi(strings.TrimSuffix(s, "d"))
		if err != nil || n < 1 || n > 90 {
			return 0, fmt.Errorf("window must be 1d-90d or a duration like 336h")
		}
		return n, nil
	}
	d, err := time.ParseDuration(s)
	if err != nil || d <= 0 || d > 90*24*time.Hour {
		return 0, fmt.Errorf("window must be 1d-90d or a duration like 336h")
	}
	days := int(d / (24 * time.Hour))
	if days < 1 {
		days = 1
	}
	return days, nil
}

// GetFeedbackNoise returns the noise report: sent/marked/false-alarm
// aggregates with marking coverage, by camera x label, camera x zone
// and hour of day.
func GetFeedbackNoise(ctx context.Context, input *FeedbackNoiseInput) (*FeedbackNoiseOutput, error) {
	days, err := parseFeedbackWindow(input.Window)
	if err != nil {
		return nil, huma.NewError(422, err.Error())
	}
	return &FeedbackNoiseOutput{Body: notifier.BuildNoiseReport(days)}, nil
}

// --- GET /api/v1/feedback/proposals ------------------------------------

type FeedbackProposalsOutput struct {
	Body struct {
		Enabled    bool                `json:"enabled"`
		WindowDays int                 `json:"window_days"`
		MinSamples int                 `json:"min_samples"`
		Proposals  []notifier.Proposal `json:"proposals"`
	}
}

// GetFeedbackProposals recomputes the deterministic proposal list from
// current data. Proposals are suggestions only; nothing applies them
// without the approve call below.
func GetFeedbackProposals(ctx context.Context, input *struct{}) (*FeedbackProposalsOutput, error) {
	resp := &FeedbackProposalsOutput{}
	resp.Body.Enabled = notifier.FeedbackEnabled()
	resp.Body.WindowDays = config.ConfigData.Alerts.Feedback.FeedbackWindowDays()
	resp.Body.MinSamples = config.ConfigData.Alerts.Feedback.FeedbackMinSamples()
	resp.Body.Proposals = notifier.BuildProposals()
	return resp, nil
}

// --- POST /api/v1/feedback/proposals/{id}/dismiss ----------------------

type ProposalIDInput struct {
	ID string `path:"id" doc:"Proposal id from GET /api/v1/feedback/proposals"`
}

type ProposalDismissOutput struct {
	Body struct {
		Status string `json:"status"`
		ID     string `json:"id"`
	}
}

// PostProposalDismiss hides one proposal for 30 days.
func PostProposalDismiss(ctx context.Context, input *ProposalIDInput) (*ProposalDismissOutput, error) {
	proposal, ok := notifier.FindProposal(input.ID)
	if !ok {
		return nil, huma.NewError(409, "proposal no longer holds (evidence changed, already applied, or already dismissed); refresh the list")
	}
	notifier.SetProposalState(proposal.ID, "dismissed", proposal.PatchSummaryZh, "")
	notifier.RecordProposalAction(proposal, "dismissed", "")
	resp := &ProposalDismissOutput{}
	resp.Body.Status = "ok"
	resp.Body.ID = proposal.ID
	return resp, nil
}

// --- POST /api/v1/feedback/proposals/{id}/undismiss --------------------

// PostProposalUndismiss undoes a dismiss (console undo toast): the
// proposal becomes eligible again immediately instead of after 30 days.
func PostProposalUndismiss(ctx context.Context, input *ProposalIDInput) (*ProposalDismissOutput, error) {
	if !notifier.ClearProposalState(input.ID) {
		return nil, huma.NewError(409, "proposal is not dismissed; nothing to undo")
	}
	if proposal, ok := notifier.FindProposal(input.ID); ok {
		notifier.RecordProposalAction(proposal, "undismissed", "")
	}
	resp := &ProposalDismissOutput{}
	resp.Body.Status = "ok"
	resp.Body.ID = input.ID
	return resp, nil
}

// --- POST /api/v1/feedback/proposals/{id}/approve ----------------------

type ProposalApproveOutput struct {
	Body struct {
		Status       string `json:"status"`
		ID           string `json:"id"`
		Kind         string `json:"kind"`
		Backup       string `json:"backup"`
		PatchSummary string `json:"patch_summary_zh"`
	}
}

// proposalApproveMu serializes approvals: two concurrent approves must
// not interleave backup/reload/rollback.
var proposalApproveMu sync.Mutex

// Test seams for the approve orchestration.
var (
	feedbackReloadCfg   = reloadCfg
	feedbackVerifyPatch = verifyProposalApplied
)

// verifyProposalApplied checks, after reload, that the patch is live
// in the running config and that the config file on disk parses and
// validates offline carrying the same patch. reloadCfg now returns
// write failures, and this read-back additionally proves the file on
// disk carries the patch, so any divergence is a rollback.
func verifyProposalApplied(p notifier.Proposal) error {
	if !notifier.ProposalPatchPresent(config.ConfigData, p) {
		return fmt.Errorf("patch is not present in the running config after reload")
	}
	if config.ConfigFile == "" {
		return nil
	}
	data, err := os.ReadFile(config.ConfigFile)
	if err != nil {
		return fmt.Errorf("cannot read back config file: %w", err)
	}
	var parsed config.Config
	if err := yml.Unmarshal(data, &parsed); err != nil {
		return fmt.Errorf("config file does not parse after save: %w", err)
	}
	if errs := parsed.ValidateOffline(); len(errs) > 0 {
		return fmt.Errorf("config file is invalid after save: %v", errs)
	}
	if !notifier.ProposalPatchPresent(parsed, p) {
		return fmt.Errorf("patch is not present in the saved config file")
	}
	return nil
}

// PostProposalApprove applies one proposal after human approval:
// recompute-validate the suggestion still holds, validate the patched
// config, back up state, reload synchronously, verify, and roll back
// wholesale on any failure.
func PostProposalApprove(ctx context.Context, input *ProposalIDInput) (*ProposalApproveOutput, error) {
	proposalApproveMu.Lock()
	defer proposalApproveMu.Unlock()

	// Recompute: approving a stale suggestion (evidence moved, rule
	// already added by hand, dismissed meanwhile) is refused, never
	// applied from a cached copy.
	proposal, ok := notifier.FindProposal(input.ID)
	if !ok {
		return nil, huma.NewError(409, "proposal no longer holds (evidence changed or already applied); refresh the list and approve the current suggestion")
	}
	if proposal.Patch == nil {
		return nil, huma.NewError(422, "this proposal is report-only: the config model cannot express the fix, so there is no patch to approve; follow the manual path in its rationale")
	}

	oldConfig := config.ConfigData
	var oldFile []byte
	if config.ConfigFile != "" {
		oldFile, _ = os.ReadFile(config.ConfigFile)
	}

	// Patch a deep copy (JSON round trip, the same shape a config PUT
	// arrives in) so a validation failure leaves the live config
	// untouched.
	raw, err := json.Marshal(oldConfig)
	if err != nil {
		return nil, huma.NewError(500, "cannot copy current config: "+err.Error())
	}
	var newConfig config.Config
	if err := json.Unmarshal(raw, &newConfig); err != nil {
		return nil, huma.NewError(500, "cannot copy current config: "+err.Error())
	}
	if err := notifier.ApplyProposalPatch(&newConfig, proposal); err != nil {
		return nil, huma.NewError(422, err.Error())
	}
	validationErrors := newConfig.Validate()
	validationErrors = append(validationErrors,
		config.ValidateGenAIWaitEnable(&oldConfig, &newConfig)...)
	if len(validationErrors) > 0 {
		return nil, huma.NewError(422, "patched config is invalid, nothing changed: "+strings.Join(validationErrors, "; "))
	}

	// Backup before anything changes; a failed backup aborts the
	// approval rather than applying unprotected.
	backupInfo, err := backup.DefaultPaths().Create("feedback-proposal")
	if err != nil {
		return nil, huma.NewError(500, "state backup failed, proposal not applied: "+err.Error())
	}

	rollback := func(cause error) error {
		log.Error().Err(cause).Str("proposal", proposal.ID).
			Msg("Proposal approval failed after backup; rolling back")
		func() {
			defer func() { _ = recover() }()
			feedbackReloadCfg(oldConfig, true, true)
		}()
		if config.ConfigFile != "" && oldFile != nil {
			if werr := os.WriteFile(config.ConfigFile, oldFile, 0o644); werr != nil {
				log.Error().Err(werr).Msg("Cannot restore config file bytes during proposal rollback")
			}
		}
		config.ConfigData = oldConfig
		return huma.NewError(500, fmt.Sprintf(
			"proposal approval failed and was rolled back (backup %s kept): %v",
			backupInfo.Name, cause))
	}

	// Synchronous reload through the config-PUT path (validate already
	// done above; reloadCfg saves, snapshots and reconnects).
	applyErr := func() (err error) {
		defer func() {
			if r := recover(); r != nil {
				err = fmt.Errorf("config reload panicked: %v", r)
			}
		}()
		return feedbackReloadCfg(newConfig, false, false)
	}()
	if applyErr != nil {
		return nil, rollback(applyErr)
	}
	if err := feedbackVerifyPatch(proposal); err != nil {
		return nil, rollback(err)
	}

	notifier.SetProposalState(proposal.ID, "approved", proposal.PatchSummaryZh, backupInfo.Name)
	notifier.RecordProposalAction(proposal, "approved", backupInfo.Name)
	log.Info().Str("proposal", proposal.ID).Str("kind", proposal.Kind).
		Str("backup", backupInfo.Name).Msg("Feedback proposal approved and applied")

	resp := &ProposalApproveOutput{}
	resp.Body.Status = "ok"
	resp.Body.ID = proposal.ID
	resp.Body.Kind = proposal.Kind
	resp.Body.Backup = backupInfo.Name
	resp.Body.PatchSummary = proposal.PatchSummaryZh
	return resp, nil
}
