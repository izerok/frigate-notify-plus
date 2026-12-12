package apiv1

import (
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/danielgtaylor/huma/v2/humatest"
	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
	"github.com/izerok/frigate-notify-plus/notifier"
)

// setupFeedbackAPI wires a temp data dir (config file, feedback store),
// a mock Frigate for config validation, and 12 sent front_door/person
// reviews ready to mark.
func setupFeedbackAPI(t *testing.T) (humatest.TestAPI, string) {
	t.Helper()
	dir := t.TempDir()
	frigate := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		_, _ = w.Write([]byte(`{"version":"0.18.0","success":true}`))
	}))
	t.Cleanup(frigate.Close)

	origConfig := config.ConfigData
	origFile := config.ConfigFile
	origDataDir := config.DataDir
	t.Cleanup(func() {
		config.ConfigData = origConfig
		config.ConfigFile = origFile
		config.DataDir = origDataDir
		notifier.SetFeedbackStateDir("")
		notifier.ClearHistory()
	})
	config.ConfigFile = filepath.Join(dir, "config.yml")
	config.DataDir = dir
	config.ConfigData = config.Config{
		App: models.App{Mode: "reviews", API: models.API{Enabled: true, Port: 8000}},
		Frigate: models.Frigate{Server: frigate.URL,
			WebAPI: models.WebAPI{Enabled: true, Interval: 30}},
		Alerts: models.Alerts{
			Feedback: models.FeedbackConfig{
				Enabled: models.BoolPtr(true), MinSamples: models.IntPtr(5),
				WindowDays: models.IntPtr(14),
			},
			Bark: []models.Bark{{
				AlertCommon: models.AlertCommon{Enabled: true},
				Server:      "https://api.day.app", DeviceKey: "test-key",
			}},
		},
	}
	// A real config file on disk: backup + save + read-back need one.
	if err := os.WriteFile(config.ConfigFile, []byte(
		"app:\n  mode: reviews\nfrigate:\n  server: "+frigate.URL+"\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	notifier.SetFeedbackStateDir(dir)
	notifier.ClearHistory()
	for i := 0; i < 12; i++ {
		ev := models.Event{Camera: "front_door", Label: "person", Zones: []string{"porch"}}
		ev.Extra.ReviewID = fmt.Sprintf("rev-fb-%d", i)
		notifier.RecordHistory(ev, []string{"bark"}, false, false)
	}
	_, api := humatest.New(t)
	Registerv1Routes(api)
	return api, dir
}

func markFalse(t *testing.T, api humatest.TestAPI, n int) {
	t.Helper()
	for i := 0; i < n; i++ {
		resp := api.Post("/api/v1/feedback", map[string]any{
			"review_id": fmt.Sprintf("rev-fb-%d", i), "verdict": "false_alarm"})
		if resp.Code != http.StatusOK {
			t.Fatalf("mark %d: %d %s", i, resp.Code, resp.Body.String())
		}
	}
}

func getProposals(t *testing.T, api humatest.TestAPI) []notifier.Proposal {
	t.Helper()
	resp := api.Get("/api/v1/feedback/proposals")
	if resp.Code != http.StatusOK {
		t.Fatalf("proposals: %d %s", resp.Code, resp.Body.String())
	}
	var body struct {
		Proposals []notifier.Proposal `json:"proposals"`
	}
	if err := json.Unmarshal(resp.Body.Bytes(), &body); err != nil {
		t.Fatal(err)
	}
	return body.Proposals
}

func TestFeedbackMarkNoiseAndApprove(t *testing.T) {
	api, dir := setupFeedbackAPI(t)
	markFalse(t, api, 9)

	resp := api.Get("/api/v1/feedback/noise?window=14d")
	if resp.Code != http.StatusOK {
		t.Fatalf("noise: %d %s", resp.Code, resp.Body.String())
	}
	var noise notifier.NoiseReport
	if err := json.Unmarshal(resp.Body.Bytes(), &noise); err != nil {
		t.Fatal(err)
	}
	if noise.Sent != 12 || noise.Marked != 9 || noise.FalseAlarm != 9 || noise.Coverage != 0.75 {
		t.Errorf("noise = sent %d marked %d false %d coverage %v",
			noise.Sent, noise.Marked, noise.FalseAlarm, noise.Coverage)
	}
	resp = api.Get("/api/v1/feedback/noise?window=bogus")
	if resp.Code != http.StatusUnprocessableEntity {
		t.Errorf("bogus window: %d, want 422", resp.Code)
	}

	proposals := getProposals(t, api)
	if len(proposals) != 1 {
		t.Fatalf("proposals = %+v, want exactly the max_threat one", proposals)
	}
	p := proposals[0]
	if p.Kind != notifier.ProposalMaxThreat || p.Patch == nil {
		t.Fatalf("proposal = %+v", p)
	}

	resp = api.Post("/api/v1/feedback/proposals/"+p.ID+"/approve", map[string]any{})
	if resp.Code != http.StatusOK {
		t.Fatalf("approve: %d %s", resp.Code, resp.Body.String())
	}
	var approved struct {
		Backup string `json:"backup"`
	}
	_ = json.Unmarshal(resp.Body.Bytes(), &approved)
	if approved.Backup == "" {
		t.Errorf("approve response lacks backup name: %s", resp.Body.String())
	}
	if _, err := os.Stat(filepath.Join(dir, "backups", approved.Backup)); err != nil {
		t.Errorf("backup file missing: %v", err)
	}
	// Rule is live and saved.
	if !notifier.ProposalPatchPresent(config.ConfigData, p) {
		t.Error("approved rule not in running config")
	}
	saved, err := os.ReadFile(config.ConfigFile)
	if err != nil || !strings.Contains(string(saved), "max_threat: 0") {
		t.Errorf("saved config lacks max_threat rule: %v\n%s", err, saved)
	}
	// Ledger recorded the approval; proposal no longer proposed.
	found := false
	for _, e := range notifier.History() {
		if e.ReasonArgs["action"] == "proposal_approved" && e.ReasonArgs["backup"] == approved.Backup {
			found = true
		}
	}
	if !found {
		t.Error("proposal_approved ledger entry missing")
	}
	if got := getProposals(t, api); len(got) != 0 {
		t.Errorf("proposals after approve = %+v", got)
	}
	// Approving again is stale, not a second rule.
	resp = api.Post("/api/v1/feedback/proposals/"+p.ID+"/approve", map[string]any{})
	if resp.Code != http.StatusConflict {
		t.Errorf("re-approve: %d, want 409 (%s)", resp.Code, resp.Body.String())
	}
	if n := len(config.ConfigData.Alerts.Routing.Rules); n != 1 {
		t.Errorf("routing rules = %d, want 1", n)
	}
}

func TestFeedbackDismissAndReportOnlyApprove(t *testing.T) {
	api, _ := setupFeedbackAPI(t)
	markFalse(t, api, 9)
	proposals := getProposals(t, api)
	if len(proposals) != 1 {
		t.Fatalf("proposals = %+v", proposals)
	}
	resp := api.Post("/api/v1/feedback/proposals/"+proposals[0].ID+"/dismiss", map[string]any{})
	if resp.Code != http.StatusOK {
		t.Fatalf("dismiss: %d %s", resp.Code, resp.Body.String())
	}
	if got := getProposals(t, api); len(got) != 0 {
		t.Errorf("dismissed proposal still listed: %+v", got)
	}
	resp = api.Post("/api/v1/feedback/proposals/fb-nonexistent/dismiss", map[string]any{})
	if resp.Code != http.StatusConflict {
		t.Errorf("dismiss unknown: %d, want 409", resp.Code)
	}
	// Undo (console toast): the proposal comes back immediately.
	resp = api.Post("/api/v1/feedback/proposals/"+proposals[0].ID+"/undismiss", map[string]any{})
	if resp.Code != http.StatusOK {
		t.Fatalf("undismiss: %d %s", resp.Code, resp.Body.String())
	}
	if got := getProposals(t, api); len(got) != 1 {
		t.Errorf("undismissed proposal not listed again: %+v", got)
	}
	// Nothing left to undo a second time.
	resp = api.Post("/api/v1/feedback/proposals/"+proposals[0].ID+"/undismiss", map[string]any{})
	if resp.Code != http.StatusConflict {
		t.Errorf("undismiss again: %d, want 409", resp.Code)
	}
}

func TestFeedbackApproveRollbackOnVerifyFailure(t *testing.T) {
	api, _ := setupFeedbackAPI(t)
	markFalse(t, api, 9)
	proposals := getProposals(t, api)
	if len(proposals) != 1 {
		t.Fatalf("proposals = %+v", proposals)
	}
	origVerify := feedbackVerifyPatch
	feedbackVerifyPatch = func(notifier.Proposal) error {
		return fmt.Errorf("injected verify failure")
	}
	t.Cleanup(func() { feedbackVerifyPatch = origVerify })

	before, _ := os.ReadFile(config.ConfigFile)
	resp := api.Post("/api/v1/feedback/proposals/"+proposals[0].ID+"/approve", map[string]any{})
	if resp.Code != http.StatusInternalServerError {
		t.Fatalf("approve with failing verify: %d %s, want 500", resp.Code, resp.Body.String())
	}
	if !strings.Contains(resp.Body.String(), "rolled back") {
		t.Errorf("response does not say rolled back: %s", resp.Body.String())
	}
	if n := len(config.ConfigData.Alerts.Routing.Rules); n != 0 {
		t.Errorf("routing rules after rollback = %d, want 0", n)
	}
	after, _ := os.ReadFile(config.ConfigFile)
	if string(after) != string(before) {
		t.Errorf("config file not restored:\nbefore:\n%s\nafter:\n%s", before, after)
	}
	// The proposal is still there to approve properly afterwards.
	if got := getProposals(t, api); len(got) != 1 {
		t.Errorf("proposals after rollback = %+v", got)
	}
}

func TestFeedbackMarkValidation(t *testing.T) {
	api, _ := setupFeedbackAPI(t)
	resp := api.Post("/api/v1/feedback", map[string]any{"review_id": "rev-fb-0", "verdict": "bogus"})
	if resp.Code != http.StatusUnprocessableEntity {
		t.Errorf("bogus verdict: %d, want 422", resp.Code)
	}
	resp = api.Post("/api/v1/feedback", map[string]any{"review_id": "rev-fb-0", "verdict": "useful"})
	if resp.Code != http.StatusOK {
		t.Fatalf("mark useful: %d %s", resp.Code, resp.Body.String())
	}
	resp = api.Post("/api/v1/feedback", map[string]any{"review_id": "rev-fb-0", "verdict": ""})
	if resp.Code != http.StatusOK {
		t.Fatalf("revoke: %d %s", resp.Code, resp.Body.String())
	}
	if _, ok := notifier.FeedbackFor("rev-fb-0"); ok {
		t.Error("verdict survived revoke")
	}
}
