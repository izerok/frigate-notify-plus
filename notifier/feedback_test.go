package notifier

import (
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
)

var feedbackTestNow = time.Date(2026, 12, 12, 12, 0, 0, 0, time.Local)

func setupFeedback(t *testing.T) string {
	t.Helper()
	dir := t.TempDir()
	origAlerts := config.ConfigData.Alerts
	origNow := feedbackNowFunc
	t.Cleanup(func() {
		config.ConfigData.Alerts = origAlerts
		feedbackNowFunc = origNow
		SetFeedbackStateDir("")
		ClearHistory()
	})
	config.ConfigData.Alerts = models.Alerts{
		Feedback: models.FeedbackConfig{
			Enabled: models.BoolPtr(true), MinSamples: models.IntPtr(5),
			WindowDays: models.IntPtr(14),
		},
		Bark: []models.Bark{{AlertCommon: models.AlertCommon{Enabled: true}}},
	}
	feedbackNowFunc = func() time.Time { return feedbackTestNow }
	SetFeedbackStateDir(dir)
	ClearHistory()
	return dir
}

func seedSent(review, camera, label string, zones []string, threat int, known bool, at time.Time) {
	prependHistory(HistoryEntry{
		Time: at, ReviewID: review, EventID: "evt-" + review, Camera: camera,
		Labels: []string{label}, Zones: zones, Kind: KindAlert,
		Decision: DecisionSent, OK: true, Result: ResultSent,
		Routing: &RoutingExplain{Threat: threat, ThreatKnown: known},
	})
}

func seedSuppressed(review, camera, label, reason string, at time.Time, coalesced int) {
	prependHistory(HistoryEntry{
		Time: at, ReviewID: review, Camera: camera, Labels: []string{label},
		Kind: KindAlert, Decision: DecisionSuppressed, ReasonCode: reason,
		Result: resultForDecision(DecisionSuppressed, reason), Coalesced: coalesced,
	})
}

func TestMarkFeedbackSnapshotRevokeAndLedgerWriteback(t *testing.T) {
	dir := setupFeedback(t)
	at := feedbackTestNow.Add(-time.Hour)
	seedSent("rev-1", "front_door", "person", []string{"porch"}, 0, true, at)

	rec, already, err := MarkFeedback("rev-1", FeedbackFalseAlarm, "telegram", "")
	if err != nil || already {
		t.Fatalf("mark: rec=%+v already=%v err=%v", rec, already, err)
	}
	if rec.Camera != "front_door" || len(rec.Labels) != 1 || rec.Labels[0] != "person" ||
		len(rec.Zones) != 1 || rec.Zones[0] != "porch" || !rec.ThreatKnown {
		t.Errorf("snapshot = %+v, want front_door/person/porch/threat-known", rec)
	}
	// Ledger entry carries the verdict; a kind=action entry exists.
	var alert, action *HistoryEntry
	for i, e := range History() {
		if e.ReviewID == "rev-1" && KindOf(e) == KindAlert {
			alert = &History()[i]
		}
		if KindOf(e) == KindAction {
			action = &History()[i]
		}
	}
	if alert == nil || alert.Feedback != FeedbackFalseAlarm || alert.FeedbackVia != "telegram" {
		t.Errorf("alert entry feedback = %+v", alert)
	}
	if action == nil || action.ReasonArgs["action"] != FeedbackFalseAlarm {
		t.Errorf("action entry = %+v", action)
	}
	if alert.Acked {
		t.Error("marking must not ack")
	}

	// Idempotent re-mark, then change of mind, then revoke.
	if _, already, _ := MarkFeedback("rev-1", FeedbackFalseAlarm, "console", ""); !already {
		t.Error("same verdict re-mark should be already=true")
	}
	if _, _, err := MarkFeedback("rev-1", FeedbackUseful, "console", ""); err != nil {
		t.Fatal(err)
	}
	if rec, ok := FeedbackFor("rev-1"); !ok || rec.Verdict != FeedbackUseful {
		t.Errorf("after change: %+v ok=%v", rec, ok)
	}
	if _, _, err := MarkFeedback("rev-1", "", "console", ""); err != nil {
		t.Fatal(err)
	}
	if _, ok := FeedbackFor("rev-1"); ok {
		t.Error("revoked verdict still present")
	}
	for _, e := range History() {
		if e.ReviewID == "rev-1" && KindOf(e) == KindAlert && e.Feedback != "" {
			t.Errorf("revoke did not clear ledger feedback: %+v", e)
		}
	}

	// Persistence: reload from disk keeps records (incl. tombstone).
	data, err := os.ReadFile(filepath.Join(dir, "feedback.jsonl"))
	if err != nil {
		t.Fatal(err)
	}
	if n := strings.Count(strings.TrimSpace(string(data)), "\n") + 1; n != 3 {
		t.Errorf("feedback.jsonl lines = %d, want 3 (mark, change, revoke)", n)
	}
	SetFeedbackStateDir(dir)
	if _, ok := FeedbackFor("rev-1"); ok {
		t.Error("revoke did not survive reload")
	}
}

func TestMarkFeedbackDisabledAndValidation(t *testing.T) {
	setupFeedback(t)
	seedSent("rev-1", "front_door", "person", nil, 0, false, feedbackTestNow)
	if _, _, err := MarkFeedback("rev-1", "bogus", "console", ""); err == nil {
		t.Error("bogus verdict accepted")
	}
	if _, _, err := MarkFeedback("", FeedbackUseful, "console", ""); err == nil {
		t.Error("empty review accepted")
	}
	config.ConfigData.Alerts.Feedback.Enabled = models.BoolPtr(false)
	if _, _, err := MarkFeedback("rev-1", FeedbackUseful, "console", ""); err == nil {
		t.Error("marking while disabled accepted")
	}
	if got := BuildProposals(); len(got) != 0 {
		t.Errorf("proposals while disabled = %v", got)
	}
}

func TestNoiseReportAggregationAndCoverage(t *testing.T) {
	setupFeedback(t)
	base := feedbackTestNow.Add(-48 * time.Hour)
	for i := 0; i < 10; i++ {
		seedSent(fmt.Sprintf("rev-fd-%d", i), "front_door", "person", []string{"porch"}, 0, true, base.Add(time.Duration(i)*time.Hour))
	}
	for i := 0; i < 4; i++ {
		seedSent(fmt.Sprintf("rev-by-%d", i), "backyard", "dog", nil, 0, false, base.Add(time.Duration(i)*time.Hour))
	}
	// GenAI update for the same review must not double-count sent.
	prependHistory(HistoryEntry{
		Time: base.Add(time.Hour), ReviewID: "rev-fd-0", Camera: "front_door",
		Labels: []string{"person"}, Kind: KindGenAIUpdate,
		Decision: DecisionSent, OK: true, Result: ResultSent,
	})
	seedSuppressed("rev-x", "front_door", "person", ReasonCooldown, base, 2)
	for i := 0; i < 6; i++ {
		if _, _, err := MarkFeedback(fmt.Sprintf("rev-fd-%d", i), FeedbackFalseAlarm, "console", ""); err != nil {
			t.Fatal(err)
		}
	}
	if _, _, err := MarkFeedback("rev-fd-6", FeedbackUseful, "console", ""); err != nil {
		t.Fatal(err)
	}
	// Snapshot-only mark: no ledger entry retained.
	if _, _, err := MarkFeedback("rev-gone", FeedbackFalseAlarm, "telegram", "garage"); err != nil {
		t.Fatal(err)
	}

	rep := buildNoiseReportAt(14, feedbackTestNow)
	if rep.Sent != 14 || rep.Marked != 7 || rep.FalseAlarm != 6 || rep.Useful != 1 {
		t.Errorf("totals sent=%d marked=%d false=%d useful=%d, want 14/7/6/1",
			rep.Sent, rep.Marked, rep.FalseAlarm, rep.Useful)
	}
	if rep.Coverage != 0.5 {
		t.Errorf("coverage = %v, want 0.5", rep.Coverage)
	}
	if rep.SnapshotOnly != 1 {
		t.Errorf("snapshot_only = %d, want 1", rep.SnapshotOnly)
	}
	if rep.Suppressed != 3 || len(rep.TopReasons) == 0 || rep.TopReasons[0].Reason != ReasonCooldown {
		t.Errorf("suppressed=%d top=%v", rep.Suppressed, rep.TopReasons)
	}
	var fd *NoiseGroup
	for i := range rep.ByCameraLabel {
		if rep.ByCameraLabel[i].Camera == "front_door" {
			fd = &rep.ByCameraLabel[i]
		}
	}
	if fd == nil || fd.Sent != 10 || fd.Marked != 7 || fd.FalseAlarm != 6 ||
		fd.CooldownSuppressed != 3 || fd.TopSuppressReason != ReasonCooldown {
		t.Errorf("front_door group = %+v", fd)
	}
	var porch *NoiseGroup
	for i := range rep.ByCameraZone {
		if rep.ByCameraZone[i].Zone == "porch" {
			porch = &rep.ByCameraZone[i]
		}
	}
	if porch == nil || porch.Sent != 10 || porch.FalseAlarm != 6 {
		t.Errorf("porch group = %+v", porch)
	}
	hourSent := 0
	for _, h := range rep.ByHour {
		hourSent += h.Sent
	}
	if hourSent != 14 {
		t.Errorf("hour sent sum = %d, want 14", hourSent)
	}
}

// seedNoisy plants sent+marked volume for one camera x label.
func seedNoisy(t *testing.T, camera, label string, sent, falseCt, usefulCt, threat int, known bool, zones []string) {
	t.Helper()
	base := feedbackTestNow.Add(-72 * time.Hour)
	for i := 0; i < sent; i++ {
		seedSent(fmt.Sprintf("rev-%s-%s-%d", camera, label, i), camera, label, zones,
			threat, known, base.Add(time.Duration(i)*time.Hour))
	}
	for i := 0; i < falseCt; i++ {
		if _, _, err := MarkFeedback(fmt.Sprintf("rev-%s-%s-%d", camera, label, i),
			FeedbackFalseAlarm, "console", ""); err != nil {
			t.Fatal(err)
		}
	}
	for i := 0; i < usefulCt; i++ {
		if _, _, err := MarkFeedback(fmt.Sprintf("rev-%s-%s-%d", camera, label, falseCt+i),
			FeedbackUseful, "console", ""); err != nil {
			t.Fatal(err)
		}
	}
}

func proposalKinds(ps []Proposal) map[string]Proposal {
	out := map[string]Proposal{}
	for _, p := range ps {
		out[p.Kind+"|"+p.Camera+"|"+p.Label] = p
	}
	return out
}

func TestProposalsFamily1And2(t *testing.T) {
	setupFeedback(t)
	// Threat known and sometimes suspicious -> family 1 plain rule.
	seedNoisy(t, "front_door", "person", 12, 8, 2, 1, true, nil)
	// Threat always Normal -> family 2 max_threat=0 rule.
	seedNoisy(t, "garage", "car", 12, 9, 1, 0, true, nil)
	// Below sample floor / below sent floor -> nothing.
	seedNoisy(t, "backyard", "dog", 12, 3, 0, 0, true, nil)
	seedNoisy(t, "porch", "cat", 6, 6, 0, 0, true, nil)

	ps := buildProposalsAt(feedbackTestNow)
	kinds := proposalKinds(ps)
	f1, ok := kinds[ProposalQuietChannel+"|front_door|person"]
	if !ok {
		t.Fatalf("family1 missing: %+v", ps)
	}
	if f1.Patch == nil || f1.Patch.Rule == nil || f1.Patch.Rule.MaxThreat != nil ||
		len(f1.Patch.Rule.Targets) != 1 || f1.Patch.Rule.Targets[0].Provider != "bark" {
		t.Errorf("family1 patch = %+v", f1.Patch)
	}
	f2, ok := kinds[ProposalMaxThreat+"|garage|car"]
	if !ok {
		t.Fatalf("family2 missing: %+v", ps)
	}
	if f2.Patch == nil || f2.Patch.Rule.MaxThreat == nil || *f2.Patch.Rule.MaxThreat != 0 {
		t.Errorf("family2 patch = %+v", f2.Patch)
	}
	for _, p := range ps {
		if p.Camera == "backyard" || p.Camera == "porch" {
			t.Errorf("below-threshold proposal emitted: %+v", p)
		}
		if p.ID == "" || p.TitleZh == "" || p.TitleEn == "" || p.RationaleZh == "" || p.RationaleEn == "" {
			t.Errorf("proposal missing id/text: %+v", p)
		}
	}
	// Stable ids across recomputes.
	again := buildProposalsAt(feedbackTestNow)
	if len(again) != len(ps) || again[0].ID != ps[0].ID {
		t.Errorf("ids unstable: %v vs %v", ps, again)
	}
	// Already-narrowed rule suppresses re-proposal.
	cfg := config.ConfigData
	if err := ApplyProposalPatch(&cfg, f1); err != nil {
		t.Fatal(err)
	}
	config.ConfigData = cfg
	if !ProposalPatchPresent(config.ConfigData, f1) {
		t.Error("patch not present after apply")
	}
	for _, p := range buildProposalsAt(feedbackTestNow) {
		if p.Kind == ProposalQuietChannel && p.Camera == "front_door" {
			t.Errorf("family1 re-proposed after rule exists: %+v", p)
		}
	}
}

func TestProposalsFamily3ZoneReportOnly(t *testing.T) {
	setupFeedback(t)
	// Sent below family-1 floor, false alarms concentrated in porch.
	seedNoisy(t, "front_door", "person", 8, 6, 0, 0, true, []string{"porch"})
	ps := buildProposalsAt(feedbackTestNow)
	kinds := proposalKinds(ps)
	p, ok := kinds[ProposalZoneExclude+"|front_door|person"]
	if !ok {
		t.Fatalf("family3 missing: %+v", ps)
	}
	if p.Patch != nil {
		t.Errorf("family3 must be report-only, patch=%+v", p.Patch)
	}
	if p.Evidence.Zone != "porch" || p.Evidence.ZoneShare < 0.8 {
		t.Errorf("family3 evidence = %+v", p.Evidence)
	}
	if err := ApplyProposalPatch(&config.ConfigData, p); err == nil {
		t.Error("report-only patch applied")
	}
}

func TestProposalsFamily4Cooldown(t *testing.T) {
	setupFeedback(t)
	config.ConfigData.Alerts.General.CameraCooldown = map[string]int{"backyard": 60}
	seedNoisy(t, "backyard", "dog", 10, 6, 2, 0, false, nil)
	base := feedbackTestNow.Add(-24 * time.Hour)
	for i := 0; i < 3; i++ {
		seedSuppressed(fmt.Sprintf("rev-cd-%d", i), "backyard", "dog", ReasonCooldown, base, 7)
	}
	ps := buildProposalsAt(feedbackTestNow)
	kinds := proposalKinds(ps)
	p, ok := kinds[ProposalCameraCooldown+"|backyard|"]
	if !ok {
		t.Fatalf("family4 missing: %+v", ps)
	}
	if p.Patch == nil || p.Patch.From != 60 || p.Patch.To != 300 {
		t.Errorf("family4 patch = %+v, want 60->300", p.Patch)
	}
	cfg := config.ConfigData
	if err := ApplyProposalPatch(&cfg, p); err != nil {
		t.Fatal(err)
	}
	if cfg.Alerts.General.CameraCooldown["backyard"] != 300 {
		t.Errorf("cooldown after apply = %v", cfg.Alerts.General.CameraCooldown)
	}
}

func TestProposalsFamily5UsefulSuppressed(t *testing.T) {
	setupFeedback(t)
	seedNoisy(t, "garage", "person", 10, 0, 9, 1, true, nil)
	base := feedbackTestNow.Add(-24 * time.Hour)
	// Two of the useful reviews were also cooldown-suppressed.
	seedSuppressed("rev-garage-person-0", "garage", "person", ReasonCooldown, base, 0)
	seedSuppressed("rev-garage-person-1", "garage", "person", ReasonQuietGlobal, base, 0)
	ps := buildProposalsAt(feedbackTestNow)
	kinds := proposalKinds(ps)
	p, ok := kinds[ProposalUsefulRelax+"|garage|person"]
	if !ok {
		t.Fatalf("family5 missing: %+v", ps)
	}
	if p.Patch != nil {
		t.Errorf("family5 must be report-only, patch=%+v", p.Patch)
	}
}

func TestProposalDismissExpiry(t *testing.T) {
	setupFeedback(t)
	seedNoisy(t, "garage", "car", 12, 9, 1, 0, true, nil)
	ps := buildProposalsAt(feedbackTestNow)
	if len(ps) == 0 {
		t.Fatal("no proposals")
	}
	id := ps[0].ID
	SetProposalState(id, "dismissed", "", "")
	for _, p := range buildProposalsAt(feedbackTestNow.Add(24 * time.Hour)) {
		if p.ID == id {
			t.Error("dismissed proposal reappeared within 30 days")
		}
	}
	found := false
	for _, p := range buildProposalsAt(feedbackTestNow.Add(31 * 24 * time.Hour)) {
		if p.ID == id {
			found = true
		}
	}
	// After 31 days the window has moved past the evidence too, so the
	// proposal legitimately disappears; expiry is asserted via state
	// age logic only when evidence still holds. Re-seed fresh evidence
	// at the later clock instead:
	if !found {
		feedbackTestNow = feedbackTestNow.Add(31 * 24 * time.Hour)
		defer func() { feedbackTestNow = feedbackTestNow.Add(-31 * 24 * time.Hour) }()
		seedNoisy(t, "garage", "car", 12, 9, 1, 0, true, nil)
		found = false
		for _, p := range buildProposalsAt(feedbackTestNow) {
			if p.ID == id {
				found = true
			}
		}
		if !found {
			t.Error("dismissed proposal did not return after 30 days with fresh evidence")
		}
	}
}

func TestQuietChannelTargetRanking(t *testing.T) {
	setupFeedback(t)
	// Only Telegram enabled -> it is the quiet channel by elimination.
	config.ConfigData.Alerts.Bark = nil
	config.ConfigData.Alerts.Telegram = []models.Telegram{{AlertCommon: models.AlertCommon{Enabled: true}}}
	target := quietChannelTarget(config.ConfigData)
	if target == nil || target.Provider != "telegram" {
		t.Errorf("target = %+v", target)
	}
	config.ConfigData.Alerts.Telegram = nil
	if target := quietChannelTarget(config.ConfigData); target != nil {
		t.Errorf("target with nothing enabled = %+v, want nil", target)
	}
	// No quiet channel: family 1 degrades to report-only.
	seedNoisy(t, "front_door", "person", 12, 8, 2, 1, true, nil)
	for _, p := range buildProposalsAt(feedbackTestNow) {
		if p.Kind == ProposalQuietChannel && p.Patch != nil {
			t.Errorf("patch generated without a quiet channel: %+v", p.Patch)
		}
	}
}
