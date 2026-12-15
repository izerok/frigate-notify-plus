package notifier

import (
	"bufio"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"sync"
	"time"

	"github.com/rs/zerolog/log"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
)

// Feedback loop (v0.4.0 WS-B).
//
// The user marks a notification useful or false_alarm (Telegram fn1:u/f
// buttons, signed ntfy/Gotify callback tokens, or the console ledger
// row). Marks are appended to feedback.jsonl with a dimension snapshot
// taken from the ledger entry at marking time (camera, labels, zones,
// threat), so the noise report still computes after the ledger entry
// ages out of retention. The newest verdict per review wins; an empty
// verdict is a revoke tombstone.
//
// The noise report aggregates a trailing window by camera x label (and
// camera x zone, and hour of day): sent (distinct reviews notified),
// marked, useful, false alarms, false-alarm rate over marked, marking
// coverage over sent (so a small marked sample cannot masquerade as a
// conclusion), ack rate, and suppression reasons.
//
// The proposal engine is deterministic thresholds over that report —
// five families, no ML. A proposal is only ever a suggestion: nothing
// in this package applies one. Approval (api/v1) recomputes, validates,
// backs up, reloads and rolls back on failure. There is deliberately
// no timer, no auto-apply path, and no silent tuning anywhere.
//
// feedback.jsonl and proposals.json are event/audit logs and are
// deliberately NOT part of state backups (same semantics as
// history.jsonl / ack.json): restoring a backup must not resurrect old
// verdicts or dismissed proposals. The one visible consequence — a
// dismissed proposal may reappear after a restore — is harmless and
// the console says so.

// Feedback verdicts, mirroring the models.Action* config values.
const (
	FeedbackUseful     = models.ActionUseful
	FeedbackFalseAlarm = models.ActionFalseAlarm
)

// feedbackRetention bounds feedback.jsonl: marks older than this are
// pruned on load (and the file rewritten) so the report window
// (<= 90 days) always has its data.
const feedbackRetention = 180 * 24 * time.Hour

// proposalDismissTTL hides a dismissed proposal for 30 days.
const proposalDismissTTL = 30 * 24 * time.Hour

// FeedbackRecord is one line of feedback.jsonl: a verdict plus the
// dimension snapshot from the ledger entry it judged. Verdict "" is a
// revoke tombstone.
type FeedbackRecord struct {
	Time        time.Time `json:"time"`
	ReviewID    string    `json:"review_id"`
	EventID     string    `json:"event_id,omitempty"`
	Camera      string    `json:"camera,omitempty"`
	Labels      []string  `json:"labels,omitempty"`
	Zones       []string  `json:"zones,omitempty"`
	Threat      int       `json:"threat"`
	ThreatKnown bool      `json:"threat_known"`
	Verdict     string    `json:"verdict"`
	Via         string    `json:"via"`
}

// ProposalState is the persisted audit state of one proposal id.
type ProposalState struct {
	Status       string    `json:"status"` // approved | dismissed
	At           time.Time `json:"at"`
	PatchSummary string    `json:"patch_summary,omitempty"`
	Backup       string    `json:"backup,omitempty"`
}

var (
	feedbackMu       sync.Mutex
	feedbackDir      string // "" = memory only
	feedbackRecords  []FeedbackRecord
	feedbackLatest   = map[string]FeedbackRecord{} // review_id -> newest non-revoke verdict
	proposalStates   = map[string]ProposalState{}
	feedbackNowFunc  = time.Now // test seam
	feedbackFileName = "feedback.jsonl"
	proposalsName    = "proposals.json"
)

// FeedbackEnabled reports whether the feedback loop is on
// (alerts.feedback.enabled, default true). Off stops recording and
// hides the report; existing marks stay on disk untouched.
func FeedbackEnabled() bool {
	return config.ConfigData.Alerts.Feedback.FeedbackEnabled()
}

// SetFeedbackStateDir points the feedback store at dir (the data
// directory, or next to the config file in legacy mode — the same dir
// the action secret lives in) and loads feedback.jsonl + proposals.json.
// Missing files are normal on first run; corrupt lines are skipped and
// never fail startup. Pass "" for memory-only state.
func SetFeedbackStateDir(dir string) {
	feedbackMu.Lock()
	defer feedbackMu.Unlock()
	feedbackDir = dir
	feedbackRecords = nil
	feedbackLatest = map[string]FeedbackRecord{}
	proposalStates = map[string]ProposalState{}
	if dir == "" {
		return
	}
	loadFeedbackFileLocked()
	if data, err := os.ReadFile(filepath.Join(dir, proposalsName)); err == nil {
		var stored map[string]ProposalState
		if err := json.Unmarshal(data, &stored); err != nil {
			log.Warn().Err(err).Msg("Cannot parse proposal state, starting empty")
		} else if stored != nil {
			proposalStates = stored
		}
	} else if !os.IsNotExist(err) {
		log.Warn().Err(err).Msg("Cannot read proposal state, starting empty")
	}
}

// loadFeedbackFileLocked reads feedback.jsonl, prunes records past the
// 180-day retention (rewriting the file when anything was pruned), and
// rebuilds the latest-verdict index. Callers hold feedbackMu.
func loadFeedbackFileLocked() {
	path := filepath.Join(feedbackDir, feedbackFileName)
	f, err := os.Open(path)
	if err != nil {
		if !os.IsNotExist(err) {
			log.Warn().Err(err).Msgf("Cannot open feedback file %q, starting empty", path)
		}
		return
	}
	defer f.Close()
	cutoff := feedbackNowFunc().Add(-feedbackRetention)
	pruned := false
	scanner := bufio.NewScanner(f)
	scanner.Buffer(make([]byte, 0, 64*1024), 1024*1024)
	for scanner.Scan() {
		line := strings.TrimSpace(scanner.Text())
		if line == "" {
			continue
		}
		var rec FeedbackRecord
		if err := json.Unmarshal([]byte(line), &rec); err != nil || rec.ReviewID == "" {
			continue // corrupt line: skip, never fail startup
		}
		if rec.Time.Before(cutoff) {
			pruned = true
			continue
		}
		feedbackRecords = append(feedbackRecords, rec)
		if rec.Verdict == "" {
			delete(feedbackLatest, rec.ReviewID)
		} else {
			feedbackLatest[rec.ReviewID] = rec
		}
	}
	if err := scanner.Err(); err != nil {
		log.Warn().Err(err).Msgf("Error reading feedback file %q, keeping what was loaded", path)
	}
	if pruned {
		rewriteFeedbackFileLocked()
	}
	if len(feedbackRecords) > 0 {
		log.Info().Msgf("Loaded %d feedback records from %q", len(feedbackRecords), path)
	}
}

// appendFeedbackLocked appends one record to feedback.jsonl best-effort:
// a failed append only warns, marking must never break a button tap.
func appendFeedbackLocked(rec FeedbackRecord) {
	if feedbackDir == "" {
		return
	}
	line, err := json.Marshal(rec)
	if err != nil {
		return
	}
	if err := os.MkdirAll(feedbackDir, 0o755); err != nil {
		return
	}
	f, err := os.OpenFile(filepath.Join(feedbackDir, feedbackFileName),
		os.O_CREATE|os.O_APPEND|os.O_WRONLY, 0o644)
	if err != nil {
		log.Warn().Err(err).Msg("Cannot append to feedback file")
		return
	}
	if _, err := f.Write(append(line, '\n')); err != nil {
		log.Warn().Err(err).Msg("Cannot write feedback file")
	}
	f.Close()
}

// rewriteFeedbackFileLocked rewrites feedback.jsonl from the in-memory
// records (retention prune), via temp file + rename.
func rewriteFeedbackFileLocked() {
	path := filepath.Join(feedbackDir, feedbackFileName)
	tmp := path + ".tmp"
	f, err := os.Create(tmp)
	if err != nil {
		return
	}
	ok := true
	for _, rec := range feedbackRecords {
		line, err := json.Marshal(rec)
		if err != nil {
			continue
		}
		if _, err := f.Write(append(line, '\n')); err != nil {
			ok = false
			break
		}
	}
	if err := f.Close(); err != nil {
		ok = false
	}
	if !ok {
		os.Remove(tmp)
		return
	}
	if err := os.Rename(tmp, path); err != nil {
		os.Remove(tmp)
	}
}

// persistProposalStatesLocked rewrites proposals.json best-effort.
func persistProposalStatesLocked() {
	if feedbackDir == "" {
		return
	}
	data, err := json.Marshal(proposalStates)
	if err != nil {
		return
	}
	if err := os.MkdirAll(feedbackDir, 0o755); err != nil {
		return
	}
	tmp := filepath.Join(feedbackDir, proposalsName+".tmp")
	if err := os.WriteFile(tmp, data, 0o600); err != nil {
		log.Warn().Err(err).Msg("Cannot save proposal state")
		return
	}
	if err := os.Rename(tmp, filepath.Join(feedbackDir, proposalsName)); err != nil {
		log.Warn().Err(err).Msg("Cannot save proposal state")
	}
}

// FeedbackFor returns the current verdict for a review, if marked.
func FeedbackFor(reviewID string) (FeedbackRecord, bool) {
	if reviewID == "" {
		return FeedbackRecord{}, false
	}
	feedbackMu.Lock()
	defer feedbackMu.Unlock()
	rec, ok := feedbackLatest[reviewID]
	return rec, ok
}

// snapshotForReviewLocked builds the dimension snapshot for a mark from
// the newest retained ledger entry for the review (the alert itself
// preferred over held/action entries). When the entry has aged out,
// only the camera hint survives — the mark still counts, it just
// groups under an unknown label.
func snapshotForReview(reviewID, cameraHint string) FeedbackRecord {
	rec := FeedbackRecord{ReviewID: reviewID, Camera: cameraHint}
	historyMu.Lock()
	defer historyMu.Unlock()
	var fallback *HistoryEntry
	for i := range historyEntries {
		e := &historyEntries[i]
		if e.ReviewID != reviewID {
			continue
		}
		switch KindOf(*e) {
		case KindAlert, KindGenAIUpdate, KindEscalation, KindTrigger:
			rec.EventID = e.EventID
			rec.Camera = e.Camera
			rec.Labels = append([]string(nil), e.Labels...)
			rec.Zones = append([]string(nil), e.Zones...)
			if e.Routing != nil {
				rec.Threat = e.Routing.Threat
				rec.ThreatKnown = e.Routing.ThreatKnown
			} else if e.GenAIThreat != "" {
				rec.ThreatKnown = true
				switch e.GenAIThreat {
				case "Critical":
					rec.Threat = 2
				case "Suspicious":
					rec.Threat = 1
				}
			}
			return rec
		default:
			if fallback == nil {
				fallback = e
			}
		}
	}
	if fallback != nil {
		rec.EventID = fallback.EventID
		if rec.Camera == "" {
			rec.Camera = fallback.Camera
		}
		rec.Labels = append([]string(nil), fallback.Labels...)
		rec.Zones = append([]string(nil), fallback.Zones...)
	}
	return rec
}

// MarkFeedback records one verdict (useful / false_alarm, or "" to
// revoke) for a review, from any channel (telegram, ntfy, gotify,
// console). It snapshots dimensions from the ledger, appends to
// feedback.jsonl, writes the verdict back onto the ledger entry, and
// records a kind=action ledger entry. Re-marking the same verdict is
// idempotent (already=true, nothing appended). Feedback is independent
// of ack: marking never acks, acking never marks.
func MarkFeedback(reviewID, verdict, via, cameraHint string) (FeedbackRecord, bool, error) {
	if reviewID == "" {
		return FeedbackRecord{}, false, fmt.Errorf("feedback requires a review id")
	}
	switch verdict {
	case "", FeedbackUseful, FeedbackFalseAlarm:
	default:
		return FeedbackRecord{}, false, fmt.Errorf("unknown feedback verdict %q", verdict)
	}
	if verdict != "" && !FeedbackEnabled() {
		return FeedbackRecord{}, false, fmt.Errorf("feedback is disabled (alerts.feedback.enabled)")
	}
	now := feedbackNowFunc()

	feedbackMu.Lock()
	current, marked := feedbackLatest[reviewID]
	if verdict == "" && !marked {
		feedbackMu.Unlock()
		return FeedbackRecord{ReviewID: reviewID}, true, nil
	}
	if verdict != "" && marked && current.Verdict == verdict {
		feedbackMu.Unlock()
		return current, true, nil
	}
	rec := snapshotForReview(reviewID, cameraHint)
	rec.Time = now
	rec.Verdict = verdict
	rec.Via = via
	feedbackRecords = append(feedbackRecords, rec)
	if verdict == "" {
		delete(feedbackLatest, reviewID)
	} else {
		feedbackLatest[reviewID] = rec
	}
	appendFeedbackLocked(rec)
	feedbackMu.Unlock()

	markFeedbackInLedger(reviewID, verdict, now, via)
	recordFeedbackActionEntry(rec)
	log.Info().Str("review_id", reviewID).Str("verdict", verdict).
		Str("via", via).Str("camera", rec.Camera).Msg("Notification feedback recorded")
	return rec, false, nil
}

// recordFeedbackActionEntry appends the kind=action ledger entry for
// one mark / re-mark / revoke.
func recordFeedbackActionEntry(rec FeedbackRecord) {
	kind := rec.Verdict
	if kind == "" {
		kind = "feedback_revoke"
	}
	entry := HistoryEntry{
		Time:       rec.Time,
		EventID:    rec.EventID,
		ReviewID:   rec.ReviewID,
		Camera:     rec.Camera,
		Labels:     rec.Labels,
		Zones:      rec.Zones,
		Kind:       KindAction,
		Decision:   DecisionSent,
		OK:         true,
		Result:     ResultSent,
		Detail:     kind + " via " + rec.Via,
		DetailCode: "action",
		DetailArgs: map[string]string{"action": kind, "via": rec.Via},
		ReasonArgs: map[string]string{
			"action": kind,
			"via":    rec.Via,
			"state":  kind,
		},
		ParentID: latestEntryID(rec.ReviewID, KindAlert, KindGenAIUpdate, KindHeld),
	}
	if rec.Verdict != "" {
		at := rec.Time
		entry.Feedback = rec.Verdict
		entry.FeedbackAt = &at
		entry.FeedbackVia = rec.Via
	}
	prependHistory(entry)
}

// markFeedbackInLedger writes the verdict back onto the newest alert /
// GenAI-update / escalation / trigger entry for the review (the ack
// pattern: an updated line with the same entry id is appended, the
// loader keeps the last line per id). A revoke clears the fields.
func markFeedbackInLedger(reviewID, verdict string, at time.Time, via string) {
	historyMu.Lock()
	defer historyMu.Unlock()
	for i, e := range historyEntries {
		if e.ReviewID != reviewID {
			continue
		}
		switch KindOf(e) {
		case KindAlert, KindGenAIUpdate, KindEscalation, KindTrigger:
		default:
			continue
		}
		if verdict == "" {
			e.Feedback = ""
			e.FeedbackAt = nil
			e.FeedbackVia = ""
		} else {
			e.Feedback = verdict
			e.FeedbackAt = &at
			e.FeedbackVia = via
		}
		historyEntries[i] = e
		appendHistoryLocked(e)
		return
	}
}

// stampFeedbackOnEntry fills the feedback fields of an entry about to
// be recorded when its review was marked before the entry landed (a
// GenAI update after the mark, a suppression of a marked review).
func stampFeedbackOnEntry(entry *HistoryEntry) {
	if entry.ReviewID == "" || entry.Feedback != "" {
		return
	}
	if rec, ok := FeedbackFor(entry.ReviewID); ok {
		at := rec.Time
		entry.Feedback = rec.Verdict
		entry.FeedbackAt = &at
		entry.FeedbackVia = rec.Via
	}
}

// --- noise report -------------------------------------------------------

// NoiseGroup is one camera x label (or camera x zone) aggregate row.
// Sent counts distinct reviews notified in the window; Marked counts
// those with a current verdict; FalseRate is over Marked, Coverage is
// Marked over Sent — both are always reported together so a rate from
// three marks cannot read as a conclusion.
type NoiseGroup struct {
	Camera             string  `json:"camera"`
	Label              string  `json:"label,omitempty"`
	Zone               string  `json:"zone,omitempty"`
	Sent               int     `json:"sent"`
	Marked             int     `json:"marked"`
	Useful             int     `json:"useful"`
	FalseAlarm         int     `json:"false_alarm"`
	FalseRate          float64 `json:"false_rate"`
	Coverage           float64 `json:"coverage"`
	Acked              int     `json:"acked"`
	AckRate            float64 `json:"ack_rate"`
	Suppressed         int     `json:"suppressed"`
	CooldownSuppressed int     `json:"cooldown_suppressed"`
	TopSuppressReason  string  `json:"top_suppress_reason,omitempty"`
	// Threat evidence for the proposal engine: highest known threat
	// among sent entries, and how many sent entries carried one.
	MaxThreat     int `json:"max_threat"`
	ThreatKnownCt int `json:"threat_known_count"`
}

// NoiseHour is one hour-of-day bucket (local time of the sent entry).
type NoiseHour struct {
	Hour       int `json:"hour"`
	Sent       int `json:"sent"`
	Marked     int `json:"marked"`
	FalseAlarm int `json:"false_alarm"`
}

// NoiseReport is the full window aggregate behind
// GET /api/v1/feedback/noise.
type NoiseReport struct {
	Enabled       bool          `json:"enabled"`
	WindowDays    int           `json:"window_days"`
	From          time.Time     `json:"from"`
	To            time.Time     `json:"to"`
	Sent          int           `json:"sent"`
	Marked        int           `json:"marked"`
	Useful        int           `json:"useful"`
	FalseAlarm    int           `json:"false_alarm"`
	FalseRate     float64       `json:"false_rate"`
	Coverage      float64       `json:"coverage"`
	Acked         int           `json:"acked"`
	Suppressed    int           `json:"suppressed"`
	TopReasons    []ReasonCount `json:"top_suppress_reasons"`
	ByCameraLabel []NoiseGroup  `json:"by_camera_label"`
	ByCameraZone  []NoiseGroup  `json:"by_camera_zone"`
	ByHour        []NoiseHour   `json:"by_hour"`
	// SnapshotOnly counts marked reviews in the window whose ledger
	// entry already aged out; their verdicts join the group rows via
	// the snapshot but not the sent denominator.
	SnapshotOnly int `json:"snapshot_only"`
	MinSamples   int `json:"min_samples"`
}

// sentReview is one distinct notified review folded from its ledger
// entries in the window.
type sentReview struct {
	reviewID    string
	camera      string
	label       string
	zones       []string
	hour        int
	sent        bool // a sent/partial entry exists (vs suppressed-only placeholder)
	acked       bool
	maxThreat   int
	threatKnown bool
	suppressed  map[string]int // reason -> count (coalesced included)
}

func primaryLabel(labels []string) string {
	if len(labels) > 0 {
		return labels[0]
	}
	return ""
}

// collectWindow folds the retained ledger + feedback index over
// [from, to] into per-review facts the report and the proposal engine
// share. Caller-visible counts are distinct reviews, not entries: an
// alert plus its GenAI update is one notified review, judged once.
func collectWindow(from, to time.Time) (reviews map[string]*sentReview, suppressedByGroup map[string]map[string]int) {
	reviews = map[string]*sentReview{}
	suppressedByGroup = map[string]map[string]int{} // camera\x00label -> reason -> n
	historyMu.Lock()
	entries := append([]HistoryEntry(nil), historyEntries...)
	historyMu.Unlock()
	for _, e := range entries {
		if e.Time.Before(from) || e.Time.After(to) {
			continue
		}
		kind := KindOf(e)
		switch kind {
		case KindAlert, KindGenAIUpdate, KindEscalation, KindTrigger:
		default:
			continue
		}
		decision := DecisionOf(e)
		key := e.ReviewID
		if key == "" {
			key = "entry:" + e.ID
		}
		if decision == DecisionSent || decision == DecisionPartial {
			r := reviews[key]
			if r == nil {
				r = &sentReview{reviewID: e.ReviewID, camera: e.Camera,
					label: primaryLabel(e.Labels), zones: e.Zones,
					hour: e.Time.Hour(), suppressed: map[string]int{}}
				reviews[key] = r
			}
			r.sent = true
			if r.camera == "" {
				r.camera = e.Camera
			}
			if r.label == "" {
				r.label = primaryLabel(e.Labels)
			}
			if len(r.zones) == 0 {
				r.zones = e.Zones
			}
			if e.Acked {
				r.acked = true
			}
			if e.Routing != nil && e.Routing.ThreatKnown {
				r.threatKnown = true
				if e.Routing.Threat > r.maxThreat {
					r.maxThreat = e.Routing.Threat
				}
			}
		} else if decision == DecisionSuppressed && e.ReasonCode != "" {
			n := 1 + e.Coalesced
			gk := e.Camera + "\x00" + primaryLabel(e.Labels)
			if suppressedByGroup[gk] == nil {
				suppressedByGroup[gk] = map[string]int{}
			}
			suppressedByGroup[gk][e.ReasonCode] += n
			// A suppressed entry for a review that also sent (quiet
			// first, released later) still counts against the review
			// for the useful-but-suppressed family.
			if e.ReviewID != "" {
				r := reviews[key]
				if r == nil {
					r = &sentReview{reviewID: e.ReviewID, camera: e.Camera,
						label: primaryLabel(e.Labels), zones: e.Zones,
						hour: e.Time.Hour(), suppressed: map[string]int{}}
					reviews[key] = r
				}
				r.suppressed[e.ReasonCode] += n
			}
		}
	}
	return reviews, suppressedByGroup
}

// BuildNoiseReport aggregates the trailing windowDays ending now.
func BuildNoiseReport(windowDays int) NoiseReport {
	return buildNoiseReportAt(windowDays, feedbackNowFunc())
}

func buildNoiseReportAt(windowDays int, now time.Time) NoiseReport {
	if windowDays < 1 {
		windowDays = config.ConfigData.Alerts.Feedback.FeedbackWindowDays()
	}
	if windowDays > 90 {
		windowDays = 90
	}
	from := now.Add(-time.Duration(windowDays) * 24 * time.Hour)
	rep := NoiseReport{
		Enabled:    FeedbackEnabled(),
		WindowDays: windowDays,
		From:       from,
		To:         now,
		MinSamples: config.ConfigData.Alerts.Feedback.FeedbackMinSamples(),
		ByHour:     make([]NoiseHour, 24),
	}
	for h := range rep.ByHour {
		rep.ByHour[h].Hour = h
	}

	reviews, suppressedByGroup := collectWindow(from, now)

	feedbackMu.Lock()
	latest := make(map[string]FeedbackRecord, len(feedbackLatest))
	for k, v := range feedbackLatest {
		latest[k] = v
	}
	feedbackMu.Unlock()

	labelGroups := map[string]*NoiseGroup{}
	zoneGroups := map[string]*NoiseGroup{}
	groupFor := func(m map[string]*NoiseGroup, camera, label, zone string) *NoiseGroup {
		k := camera + "\x00" + label + "\x00" + zone
		g := m[k]
		if g == nil {
			g = &NoiseGroup{Camera: camera, Label: label, Zone: zone}
			m[k] = g
		}
		return g
	}
	reasonTotals := map[string]int{}
	for gk, reasons := range suppressedByGroup {
		parts := strings.SplitN(gk, "\x00", 2)
		g := groupFor(labelGroups, parts[0], parts[1], "")
		for reason, n := range reasons {
			g.Suppressed += n
			reasonTotals[reason] += n
			if reason == ReasonCooldown {
				g.CooldownSuppressed += n
			}
			rep.Suppressed += n
		}
	}

	// Sent reviews only: suppressed-only placeholders exist for the
	// useful-but-suppressed proposal family and never count as sent.
	for _, r := range reviews {
		if !r.sent {
			continue
		}
		rep.Sent++
		rep.ByHour[r.hour].Sent++
		lg := groupFor(labelGroups, r.camera, r.label, "")
		lg.Sent++
		if r.threatKnown {
			lg.ThreatKnownCt++
			if r.maxThreat > lg.MaxThreat {
				lg.MaxThreat = r.maxThreat
			}
		}
		if r.acked {
			rep.Acked++
			lg.Acked++
		}
		for _, zone := range r.zones {
			groupFor(zoneGroups, r.camera, "", zone).Sent++
		}
		rec, marked := latest[r.reviewID]
		if !marked || r.reviewID == "" {
			continue
		}
		rep.Marked++
		rep.ByHour[r.hour].Marked++
		lg.Marked++
		for _, zone := range r.zones {
			groupFor(zoneGroups, r.camera, "", zone).Marked++
		}
		if rec.Verdict == FeedbackFalseAlarm {
			rep.FalseAlarm++
			rep.ByHour[r.hour].FalseAlarm++
			lg.FalseAlarm++
			for _, zone := range r.zones {
				groupFor(zoneGroups, r.camera, "", zone).FalseAlarm++
			}
		} else {
			rep.Useful++
			lg.Useful++
			for _, zone := range r.zones {
				groupFor(zoneGroups, r.camera, "", zone).Useful++
			}
		}
	}

	// Snapshot-only marks: verdict recorded inside the window for a
	// review with no sent entry retained. They join their snapshot
	// group rows (marked/useful/false) but never the sent denominator
	// or the coverage numerator.
	for reviewID, rec := range latest {
		if rec.Time.Before(from) || rec.Time.After(now) {
			continue
		}
		if r, ok := reviews[reviewID]; ok && r.sent {
			continue
		}
		rep.SnapshotOnly++
		lg := groupFor(labelGroups, rec.Camera, primaryLabel(rec.Labels), "")
		lg.Marked++
		if rec.Verdict == FeedbackFalseAlarm {
			lg.FalseAlarm++
		} else {
			lg.Useful++
		}
		for _, zone := range rec.Zones {
			zg := groupFor(zoneGroups, rec.Camera, "", zone)
			zg.Marked++
			if rec.Verdict == FeedbackFalseAlarm {
				zg.FalseAlarm++
			} else {
				zg.Useful++
			}
		}
	}

	finish := func(g *NoiseGroup) {
		if g.Marked > 0 {
			g.FalseRate = float64(g.FalseAlarm) / float64(g.Marked)
		}
		if g.Sent > 0 {
			g.Coverage = float64(g.Marked) / float64(g.Sent)
			if g.Coverage > 1 {
				g.Coverage = 1
			}
			g.AckRate = float64(g.Acked) / float64(g.Sent)
		}
	}
	for gk, g := range labelGroups {
		_ = gk
		finish(g)
		// Top suppression reason for the group.
		reasons := suppressedByGroup[g.Camera+"\x00"+g.Label]
		best, bestN := "", 0
		for reason, n := range reasons {
			if n > bestN || (n == bestN && reason < best) {
				best, bestN = reason, n
			}
		}
		g.TopSuppressReason = best
		rep.ByCameraLabel = append(rep.ByCameraLabel, *g)
	}
	for _, g := range zoneGroups {
		finish(g)
		rep.ByCameraZone = append(rep.ByCameraZone, *g)
	}
	sortNoiseGroups(rep.ByCameraLabel)
	sortNoiseGroups(rep.ByCameraZone)
	if rep.Marked > 0 {
		rep.FalseRate = float64(rep.FalseAlarm) / float64(rep.Marked)
	}
	if rep.Sent > 0 {
		rep.Coverage = float64(rep.Marked) / float64(rep.Sent)
		if rep.Coverage > 1 {
			rep.Coverage = 1
		}
	}
	for reason, n := range reasonTotals {
		rep.TopReasons = append(rep.TopReasons, ReasonCount{Reason: reason, Count: n})
	}
	sort.Slice(rep.TopReasons, func(i, j int) bool {
		if rep.TopReasons[i].Count != rep.TopReasons[j].Count {
			return rep.TopReasons[i].Count > rep.TopReasons[j].Count
		}
		return rep.TopReasons[i].Reason < rep.TopReasons[j].Reason
	})
	if rep.TopReasons == nil {
		rep.TopReasons = []ReasonCount{}
	}
	if rep.ByCameraLabel == nil {
		rep.ByCameraLabel = []NoiseGroup{}
	}
	if rep.ByCameraZone == nil {
		rep.ByCameraZone = []NoiseGroup{}
	}
	return rep
}

// sortNoiseGroups orders rows noisiest first: false alarms, then sent,
// then camera/label/zone for determinism.
func sortNoiseGroups(gs []NoiseGroup) {
	sort.Slice(gs, func(i, j int) bool {
		if gs[i].FalseAlarm != gs[j].FalseAlarm {
			return gs[i].FalseAlarm > gs[j].FalseAlarm
		}
		if gs[i].Sent != gs[j].Sent {
			return gs[i].Sent > gs[j].Sent
		}
		if gs[i].Camera != gs[j].Camera {
			return gs[i].Camera < gs[j].Camera
		}
		if gs[i].Label != gs[j].Label {
			return gs[i].Label < gs[j].Label
		}
		return gs[i].Zone < gs[j].Zone
	})
}
