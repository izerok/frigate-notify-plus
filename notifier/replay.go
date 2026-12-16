package notifier

import (
	"slices"
	"sort"
	"strings"
	"time"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
)

// Rule replay preview (read-only): re-judge the retained ledger's
// alert entries through a PROPOSED config, so "if I set the cooldown
// to 5 minutes, what would the last 7 days have done?" is answered by
// the backend's real decision functions (checkAlertFiltersAt,
// ruleMatches via applyRoutingExplainFor, the cooldown / visit /
// hourly-cap / incident trackers) instead of a frontend re-implementation
// that drifts. Nothing is sent, nothing is written, nothing is
// applied: the preview only counts.
//
// Honesty rules, because the ledger does not record everything:
//   - Detection score and sub-label are not in the ledger. A profile
//     filter that needs them makes that profile's eligibility
//     unknown; an entry is only "unknown" when no definitely-eligible
//     routed profile remains.
//   - A routing rule with a threat bound, judged on an entry whose
//     threat was never known, is evaluated at both extremes; if the
//     routed set differs, the entry is unknown, not guessed.
//   - Upstream (event-layer) filters are re-judged from the fields
//     the ledger does record: excluded cameras, global quiet hours
//     at the entry's own clock, zones and labels. What the ledger
//     does not record — snapshot presence (nosnap), detection
//     score, sub-label, license plate, audio-only — is unknown
//     when the proposal tightens that gate versus the current
//     config; when it is unchanged, an entry that rang (or was
//     held downstream) demonstrably passed it, and one held by
//     that very gate stays held. Stateful dedupe (notify_once /
//     already-notified zone) and backfill-overflow entries (never
//     judged live) stay unknown rather than guessed.
//   - Switch and mute history is not recorded; the preview assumes
//     switches on and nothing muted, and says so in Assumptions.
//   - Sample size and actual coverage are reported; a thin sample is
//     flagged unreliable instead of dressing guesses as numbers.
//
// The comparison baseline is what actually happened (the recorded
// decision), so newly-suppressed / newly-released read as "versus
// your last N days as they really rang".

// profileMeta is one provider profile reduced to what eligibility
// judging needs, built from an explicit config (the proposed one),
// in the same provider order allProfileSenders uses live. A test pins
// the two enumerations together so they cannot drift.
type profileMeta struct {
	name    string
	index   int
	enabled bool
	filters models.AlertFilter
}

func profileMetas(cfg config.Config) []profileMeta {
	var out []profileMeta
	add := func(name string, n int, common func(int) models.AlertCommon) {
		for i := 0; i < n; i++ {
			c := common(i)
			out = append(out, profileMeta{name: name, index: i, enabled: c.Enabled, filters: c.Filters})
		}
	}
	a := cfg.Alerts
	add("apprise_api", len(a.AppriseAPI), func(i int) models.AlertCommon { return a.AppriseAPI[i].AlertCommon })
	add("bark", len(a.Bark), func(i int) models.AlertCommon { return a.Bark[i].AlertCommon })
	add("discord", len(a.Discord), func(i int) models.AlertCommon { return a.Discord[i].AlertCommon })
	add("gotify", len(a.Gotify), func(i int) models.AlertCommon { return a.Gotify[i].AlertCommon })
	add("matrix", len(a.Matrix), func(i int) models.AlertCommon { return a.Matrix[i].AlertCommon })
	add("mattermost", len(a.Mattermost), func(i int) models.AlertCommon { return a.Mattermost[i].AlertCommon })
	add("ntfy", len(a.Ntfy), func(i int) models.AlertCommon { return a.Ntfy[i].AlertCommon })
	add("pushover", len(a.Pushover), func(i int) models.AlertCommon { return a.Pushover[i].AlertCommon })
	add("signal", len(a.Signal), func(i int) models.AlertCommon { return a.Signal[i].AlertCommon })
	add("smtp", len(a.SMTP), func(i int) models.AlertCommon { return a.SMTP[i].AlertCommon })
	add("telegram", len(a.Telegram), func(i int) models.AlertCommon { return a.Telegram[i].AlertCommon })
	add("webhook", len(a.Webhook), func(i int) models.AlertCommon { return a.Webhook[i].AlertCommon })
	return out
}

// upstreamJudge re-judges the event-layer filters for one ledger
// entry under the proposed config, comparing unrecorded-field
// gates against the current config (see the honesty rules above).
// It returns a suppression reason, or an unknown-bucket reason, or
// neither when the entry passes upstream. origRang is what
// actually happened; e.ReasonCode says where it stopped.
func upstreamJudge(proposed, current config.Config, e HistoryEntry, origRang bool) (suppress, unknown string) {
	// Stateful / never-judged entries cannot be re-judged honestly.
	switch e.ReasonCode {
	case ReasonNotifyOnce, ReasonAlreadyNotifiedZone:
		if !origRang {
			return "", "upstream_filter"
		}
	case ReasonBackfillOverflow:
		if !origRang {
			return "", "backfill_overflow"
		}
	}
	// Detection-severity reviews: known from the recorded reason.
	if e.ReasonCode == ReasonDetectionOnly && !proposed.Alerts.General.NotifyDetections {
		return ReasonDetectionOnly, ""
	}
	// Audio-only: the ledger does not record the event type.
	if strings.EqualFold(proposed.Alerts.General.AudioOnly, "drop") {
		if e.ReasonCode == ReasonAudioOnly {
			return ReasonAudioOnly, ""
		}
		if !strings.EqualFold(current.Alerts.General.AudioOnly, "drop") {
			return "", "audio_only_unknown"
		}
		if upstreamBefore(e.ReasonCode, ReasonAudioOnly) {
			return "", "audio_only_unknown"
		}
	}
	// Excluded cameras: recorded camera, exact.
	if slices.Contains(proposed.Frigate.Cameras.Exclude, e.Camera) {
		return ReasonCameraExcluded, ""
	}
	// No media at all is a fact about the event, not the config.
	if e.ReasonCode == ReasonNoMedia {
		return ReasonNoMedia, ""
	}
	// Nosnap: snapshot presence is not in the ledger.
	if strings.EqualFold(proposed.Alerts.General.NoSnap, "drop") {
		if e.ReasonCode == ReasonNosnap {
			return ReasonNosnap, ""
		}
		if !strings.EqualFold(current.Alerts.General.NoSnap, "drop") {
			return "", "nosnap_unknown"
		}
		if upstreamBefore(e.ReasonCode, ReasonNosnap) {
			return "", "nosnap_unknown"
		}
	}
	// Global quiet hours at the entry's own clock.
	if quietAt(proposed.Alerts.Quiet, e.Time) {
		return ReasonQuietGlobal, ""
	}
	// Zones from the ledger (empty = unzoned as recorded).
	z := proposed.Alerts.Zones
	if strings.EqualFold(z.Unzoned, "drop") && len(e.Zones) == 0 {
		return ReasonZoneUnzoned, ""
	}
	for _, zone := range e.Zones {
		if slices.Contains(z.Block, zone) {
			return ReasonZoneBlocked, ""
		}
	}
	if len(z.Allow) > 0 && len(e.Zones) > 0 &&
		!slices.ContainsFunc(e.Zones, func(zone string) bool { return slices.Contains(z.Allow, zone) }) {
		return ReasonZoneBlocked, ""
	}
	// Unzoned with an allow list passes live (the event layer
	// returns early on no zones unless unzoned=drop, handled above).
	// Labels: the entry passes if any recorded label passes.
	lb := proposed.Alerts.Labels
	labelPass, labelBlocked := false, false
	for _, label := range e.Labels {
		if slices.Contains(lb.Block, label) {
			labelBlocked = true
			continue
		}
		if len(lb.Allow) == 0 || slices.Contains(lb.Allow, label) {
			labelPass = true
		}
	}
	if !labelPass {
		if labelBlocked {
			return ReasonLabelBlocked, ""
		}
		return ReasonLabelNotAllowed, ""
	}
	// Minimum score: the score is not in the ledger.
	if proposed.Alerts.Labels.MinScore > current.Alerts.Labels.MinScore {
		return "", "min_score_unknown"
	}
	if e.ReasonCode == ReasonMinScore {
		if proposed.Alerts.Labels.MinScore >= current.Alerts.Labels.MinScore &&
			proposed.Alerts.Labels.MinScore > 0 {
			return ReasonMinScore, ""
		}
		if proposed.Alerts.Labels.MinScore > 0 {
			return "", "min_score_unknown"
		}
	}
	if proposed.Alerts.Labels.MinScore > 0 && upstreamBefore(e.ReasonCode, ReasonMinScore) {
		return "", "min_score_unknown"
	}
	// Sub-label / license plate allow+block lists.
	if r, u := listGateUnknown(proposed.Alerts.SubLabels, current.Alerts.SubLabels,
		e.ReasonCode, ReasonSublabelBlocked, "sublabel_unknown"); r != "" || u != "" {
		return r, u
	}
	if r, u := listGateUnknown(
		models.Labels{Allow: proposed.Alerts.LicensePlate.Allow, Block: proposed.Alerts.LicensePlate.Block},
		models.Labels{Allow: current.Alerts.LicensePlate.Allow, Block: current.Alerts.LicensePlate.Block},
		e.ReasonCode, ReasonLicensePlate, "license_plate_unknown"); r != "" || u != "" {
		return r, u
	}
	return "", ""
}

// upstreamBefore reports whether an entry stopped at a gate before
// the named one in live order, so whether it would pass the named
// (unrecorded-field) gate is genuinely unknown. Downstream reasons
// and rang entries passed every upstream gate.
func upstreamBefore(reason, gate string) bool {
	order := []string{ReasonDetectionOnly, ReasonAudioOnly, ReasonCameraExcluded,
		ReasonNoMedia, ReasonNosnap, ReasonQuietGlobal, ReasonZoneBlocked,
		ReasonZoneUnzoned, ReasonLabelBlocked, ReasonLabelNotAllowed,
		ReasonMinScore, ReasonSublabelBlocked, ReasonLicensePlate}
	ri, gi := -1, -1
	for i, r := range order {
		if r == reason {
			ri = i
		}
		if r == gate {
			gi = i
		}
	}
	return ri >= 0 && gi >= 0 && ri < gi
}

// listGateUnknown judges an allow/block list gate whose value
// (sub-label, plate) the ledger does not record.
func listGateUnknown(proposed, current models.Labels, origReason, reason, unknown string) (string, string) {
	proposedSet := len(proposed.Allow) > 0 || len(proposed.Block) > 0
	if !proposedSet {
		return "", ""
	}
	same := slices.Equal(proposed.Allow, current.Allow) && slices.Equal(proposed.Block, current.Block)
	if origReason == reason {
		if same {
			return reason, ""
		}
		return "", unknown
	}
	if !same {
		return "", unknown
	}
	if upstreamBefore(origReason, reason) {
		return "", unknown
	}
	return "", ""
}

// quietAt mirrors the live quiet-hours check (strictly inside the
// window, overnight wraps) at an explicit clock. An unset bound
// means no quiet hours.
func quietAt(q models.Quiet, at time.Time) bool {
	if q.Start == "" || q.End == "" {
		return false
	}
	start, err1 := time.Parse("15:04", q.Start)
	end, err2 := time.Parse("15:04", q.End)
	if err1 != nil || err2 != nil || start.Equal(end) {
		return false
	}
	cur, _ := time.Parse("15:04:05", at.Format("15:04:05"))
	if end.Before(start) {
		return cur.After(start) || cur.Before(end)
	}
	return cur.After(start) && cur.Before(end)
}

// ReplayPreview is the counted outcome of one replay. Sample ids are
// capped per bucket so the console can link a few entries for
// spot-checking without shipping the whole ledger back.
type ReplayPreview struct {
	Days          int       `json:"days"`
	Sample        int       `json:"sample"`
	CoverageFrom  time.Time `json:"coverage_from,omitempty"`
	CoverageTo    time.Time `json:"coverage_to,omitempty"`
	CoverageHours float64   `json:"coverage_hours"`
	Truncated     bool      `json:"truncated"`
	Reliable      bool      `json:"reliable"`
	// WouldSend counts first rings that pass every gate under the
	// proposed config; summaries are counted separately.
	WouldSend         int `json:"would_send"`
	VisitSummaries    int `json:"visit_summaries"`
	IncidentSummaries int `json:"incident_summaries"`
	IncidentFolded    int `json:"incident_folded"`
	NewlySuppressed   int `json:"newly_suppressed"`
	// SuppressedBy decomposes NewlySuppressed only, so the parts
	// always sum to the headline "fewer rings" number.
	SuppressedBy  map[string]int `json:"suppressed_by,omitempty"`
	NewlyReleased int            `json:"newly_released"`
	StillSent     int            `json:"still_sent"`
	// StillSuppressed were held back before and still are;
	// StillSuppressedBy is their own decomposition, never mixed
	// into SuppressedBy.
	StillSuppressed   int            `json:"still_suppressed"`
	StillSuppressedBy map[string]int `json:"still_suppressed_by,omitempty"`
	Unknown           int            `json:"unknown"`
	UnknownBy         map[string]int `json:"unknown_by,omitempty"`
	// Feedback impact among newly suppressed: useful marks are the
	// misfire the user fears; false-alarm marks are the win.
	UsefulSuppressed     int `json:"useful_suppressed"`
	FalseAlarmSuppressed int `json:"false_alarm_suppressed"`
	// HighestThreatSuppressed is the top known threat level (0/1/2)
	// among newly suppressed, -1 when none carried a known threat.
	HighestThreatSuppressed int                 `json:"highest_threat_suppressed"`
	Samples                 map[string][]string `json:"samples,omitempty"`
	Assumptions             []string            `json:"assumptions"`
}

// ReplayPreviewFor replays the retained ledger through cfg over the
// trailing days window ending at now, comparing unrecorded-field
// upstream gates against the live config. Read-only.
func ReplayPreviewFor(cfg config.Config, days int, now time.Time) ReplayPreview {
	return ReplayPreviewAgainst(cfg, config.ConfigData, days, now)
}

// ReplayPreviewAgainst is ReplayPreviewFor with the current config
// explicit (the API passes the saved config; the storm suggestion
// passes it too, so unchanged unrecorded-field gates are judged by
// what actually happened instead of flooding the unknown bucket).
func ReplayPreviewAgainst(cfg, current config.Config, days int, now time.Time) ReplayPreview {
	if days < 1 {
		days = 7
	}
	if days > 30 {
		days = 30
	}
	from := now.Add(-time.Duration(days) * 24 * time.Hour)
	all := History()
	var entries []HistoryEntry
	for _, e := range all {
		if e.Time.Before(from) || e.Time.After(now) {
			continue
		}
		if KindOf(e) != KindAlert || e.IsTest {
			continue
		}
		entries = append(entries, e)
	}
	sort.SliceStable(entries, func(i, j int) bool { return entries[i].Time.Before(entries[j].Time) })

	out := ReplayPreview{
		Days: days, Sample: len(entries),
		SuppressedBy: map[string]int{}, StillSuppressedBy: map[string]int{},
		UnknownBy: map[string]int{},
		Samples:   map[string][]string{}, HighestThreatSuppressed: -1,
		Assumptions: []string{"switches_assumed_on", "mutes_assumed_off"},
	}
	if len(entries) > 0 {
		out.CoverageFrom = entries[0].Time
		out.CoverageTo = entries[len(entries)-1].Time
		out.CoverageHours = out.CoverageTo.Sub(out.CoverageFrom).Hours()
	}
	// Truncated: the ledger is at its retention cap and its oldest
	// retained entry is younger than the window start, so part of the
	// window may already have been trimmed away.
	if len(all) >= HistoryRetention() && len(all) > 0 {
		oldest := all[len(all)-1].Time
		for _, e := range all {
			if e.Time.Before(oldest) {
				oldest = e.Time
			}
		}
		out.Truncated = oldest.After(from)
	}
	out.Reliable = out.Sample >= 20 && out.CoverageHours >= 24

	gen := cfg.Alerts.General
	metas := profileMetas(cfg)
	var cooldown cooldownTracker
	var visits visitTracker
	capTracker := hourlyCapTracker{now: time.Now}
	var incidents incidentCore

	addSample := func(bucket, id string) {
		if id != "" && len(out.Samples[bucket]) < 5 {
			out.Samples[bucket] = append(out.Samples[bucket], id)
		}
	}
	unknown := func(e HistoryEntry, why string) {
		out.Unknown++
		out.UnknownBy[why]++
		addSample("unknown", e.ID)
	}
	// count folds one judged entry into the preview. The two
	// decompositions stay separate so each sums to its headline.
	count := func(e HistoryEntry, origRang bool, suppressReason string, threat int, threatKnown bool) {
		switch {
		case suppressReason == "" && origRang:
			out.WouldSend++
			out.StillSent++
		case suppressReason == "" && !origRang:
			out.WouldSend++
			out.NewlyReleased++
			addSample("newly_released", e.ID)
		case suppressReason != "" && origRang:
			out.NewlySuppressed++
			out.SuppressedBy[suppressReason]++
			addSample("newly_suppressed", e.ID)
			if e.Feedback == FeedbackUseful {
				out.UsefulSuppressed++
				addSample("useful_suppressed", e.ID)
			}
			if e.Feedback == FeedbackFalseAlarm {
				out.FalseAlarmSuppressed++
			}
			if threatKnown && threat > out.HighestThreatSuppressed {
				out.HighestThreatSuppressed = threat
			}
		default:
			out.StillSuppressed++
			out.StillSuppressedBy[suppressReason]++
		}
	}

	for _, e := range entries {
		origRang := false
		switch DecisionOf(e) {
		case DecisionSent, DecisionPartial, DecisionFailed:
			origRang = true
		}
		if len(e.Labels) == 0 || e.Camera == "" {
			unknown(e, "missing_label_or_camera")
			continue
		}
		event := models.Event{
			Camera: e.Camera, Label: e.Labels[0],
			Zones: e.Zones, CurrentZones: e.Zones,
		}
		threatKnown := e.GenAIThreat != "" || (e.Routing != nil && e.Routing.ThreatKnown)
		threat := 0
		if e.Routing != nil {
			threat = e.Routing.Threat
		}
		switch e.GenAIThreat {
		case "Critical":
			threat, threatKnown = 2, true
		case "Suspicious":
			threat, threatKnown = 1, true
		case "Normal":
			threat, threatKnown = 0, true
		}
		if threatKnown {
			event.Extra.GenAIThreatLevel = []string{"Normal", "Suspicious", "Critical"}[threat]
		}
		events := []models.Event{event}

		// Upstream event-layer filters first, mirroring live order:
		// widening quiet hours or excluding a camera must show up
		// here, not as "no impact".
		if suppress, why := upstreamJudge(cfg, current, e, origRang); why != "" {
			unknown(e, why)
			continue
		} else if suppress != "" {
			count(e, origRang, suppress, threat, threatKnown)
			continue
		}

		// Provider filters at the entry's own clock. A profile whose
		// filter needs score/sub-label data the ledger lacks is
		// eligibility-unknown, not silently passed or dropped.
		var known, unknownSenders []alertSender
		for _, m := range metas {
			if !m.enabled {
				continue
			}
			sender := alertSender{name: m.name, index: m.index, enabled: true, filters: m.filters}
			if len(m.filters.Sublabels) > 0 || len(m.filters.MinScore) > 0 {
				// Judge the knowable part with those two filters lifted;
				// only a profile that passes the rest is truly unknown.
				lifted := m.filters
				lifted.Sublabels, lifted.MinScore = nil, nil
				if ok, _, _ := checkAlertFiltersAt(events, lifted, notifMeta{m.name, m.index}, e.Time); ok {
					unknownSenders = append(unknownSenders, sender)
				}
				continue
			}
			if ok, _, _ := checkAlertFiltersAt(events, m.filters, notifMeta{m.name, m.index}, e.Time); ok {
				known = append(known, sender)
			}
		}
		kept, _ := applyRoutingExplainFor(cfg.Alerts.Routing, known, events)
		if len(kept) == 0 && len(unknownSenders) > 0 {
			keptUnknown, _ := applyRoutingExplainFor(cfg.Alerts.Routing, unknownSenders, events)
			if len(keptUnknown) > 0 {
				unknown(e, "score_or_sublabel_filter")
				continue
			}
		}
		if !threatKnown && routingHasThreatBound(cfg.Alerts.Routing) && len(known) > 0 {
			// Judge at all three threat levels (a min=max=1 rule
			// differs only in the middle); only a routed set that
			// changes with the unknown verdict is honestly unknown.
			threatUnknown := false
			for _, level := range []string{"Suspicious", "Critical"} {
				alt := event
				alt.Extra.GenAIThreatLevel = level
				keptAlt, _ := applyRoutingExplainFor(cfg.Alerts.Routing, known, []models.Event{alt})
				if !sameSenderKeys(kept, keptAlt) {
					threatUnknown = true
					break
				}
			}
			if threatUnknown {
				unknown(e, "threat_unknown")
				continue
			}
		}

		suppressReason := ""
		pendingIncident := ""
		switch {
		case len(kept) == 0:
			suppressReason = ReasonNoEligibleProvider
			if len(known) > 0 {
				suppressReason = ReasonRoutingNoTarget
			}
		default:
			// Incident grouping before cooldown, mirroring live order.
			if gen.IncidentGroupingOn() && slices.Contains(gen.IncidentLabels(), e.Labels[0]) &&
				!(threatKnown && threat == 2) {
				v := incidents.step(e.Camera, e.Labels[0], gen, e.Time)
				if v.closed != nil {
					out.IncidentSummaries++
				}
				if v.action == incidentFold {
					suppressReason = ReasonIncidentMerged
					out.IncidentFolded++
				} else if v.action == incidentCandidate {
					pendingIncident = v.id
				}
			}
			if suppressReason == "" {
				cooldown.mu.Lock()
				prevGlobal, prevCamera := cooldown.lastGlobal, cooldown.lastCamera[e.Camera]
				allowed := cooldown.allowAt(e.Camera, gen, e.Time)
				cooldown.mu.Unlock()
				if !allowed {
					suppressReason = ReasonCooldown
				} else {
					merged, _, _, owed := visits.checkMode(e.Camera, e.Labels[0], gen, e.Time, false)
					if owed {
						out.VisitSummaries++
					}
					if merged {
						// Folded repeats hand the cooldown slot back,
						// exactly as live.
						cooldown.release(cooldownReservation{
							camera: e.Camera, stamp: e.Time,
							prevGlobal: prevGlobal, prevCamera: prevCamera, held: true})
						suppressReason = ReasonVisitMerged
					} else {
						capTracker.mu.Lock()
						capOK := gen.MaxNotificationsPerHour <= 0 ||
							capTracker.allowAt(gen.MaxNotificationsPerHour, e.Time)
						capTracker.mu.Unlock()
						if !capOK {
							suppressReason = ReasonHourlyCap
						}
					}
				}
			}
		}
		if pendingIncident != "" {
			if suppressReason == "" {
				incidents.activate(pendingIncident, senderKeyList(kept))
			} else {
				incidents.cancel(pendingIncident)
			}
		}

		count(e, origRang, suppressReason, threat, threatKnown)
	}
	// Close whatever is still open at the window end: summaries that
	// would follow once it goes quiet count toward the preview.
	out.VisitSummaries += len(visits.flushExpiredMode(now.Add(24*time.Hour), false))
	out.IncidentSummaries += len(incidents.flushExpired(now.Add(24 * time.Hour)))
	if len(out.SuppressedBy) == 0 {
		out.SuppressedBy = nil
	}
	if len(out.StillSuppressedBy) == 0 {
		out.StillSuppressedBy = nil
	}
	if len(out.UnknownBy) == 0 {
		out.UnknownBy = nil
	}
	if len(out.Samples) == 0 {
		out.Samples = nil
	}
	return out
}

func routingHasThreatBound(r models.Routing) bool {
	for _, rule := range r.Rules {
		if !rule.EnabledOrDefault() {
			continue
		}
		if models.DerefInt(rule.MinThreat, -1) != -1 || models.DerefInt(rule.MaxThreat, -1) != -1 {
			return true
		}
	}
	return false
}

func sameSenderKeys(a, b []alertSender) bool {
	ka, kb := senderKeyList(a), senderKeyList(b)
	slices.Sort(ka)
	slices.Sort(kb)
	return slices.Equal(ka, kb)
}
