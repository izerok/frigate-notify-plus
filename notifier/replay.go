package notifier

import (
	"slices"
	"sort"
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
//   - Entries the event layer suppressed before the send funnel
//     (label/zone/score/quiet filters upstream) cannot be re-judged
//     here and land in the unknown bucket with that reason.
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

// upstreamReasons are suppressions decided before the send funnel
// (events package); the preview cannot re-judge them from ledger
// fields alone.
var upstreamReasons = map[string]bool{
	ReasonDetectionOnly: true, ReasonAudioOnly: true, ReasonCameraExcluded: true,
	ReasonNoMedia: true, ReasonNotifyOnce: true, ReasonAlreadyNotifiedZone: true,
	ReasonNosnap: true, ReasonQuietGlobal: true, ReasonZoneBlocked: true,
	ReasonZoneUnzoned: true, ReasonLabelBlocked: true, ReasonLabelNotAllowed: true,
	ReasonSublabelBlocked: true, ReasonMinScore: true, ReasonLicensePlate: true,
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
	WouldSend         int            `json:"would_send"`
	VisitSummaries    int            `json:"visit_summaries"`
	IncidentSummaries int            `json:"incident_summaries"`
	IncidentFolded    int            `json:"incident_folded"`
	NewlySuppressed   int            `json:"newly_suppressed"`
	SuppressedBy      map[string]int `json:"suppressed_by,omitempty"`
	NewlyReleased     int            `json:"newly_released"`
	StillSent         int            `json:"still_sent"`
	StillSuppressed   int            `json:"still_suppressed"`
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
// trailing days window ending at now. Read-only.
func ReplayPreviewFor(cfg config.Config, days int, now time.Time) ReplayPreview {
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
		SuppressedBy: map[string]int{}, UnknownBy: map[string]int{},
		Samples: map[string][]string{}, HighestThreatSuppressed: -1,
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
		if !origRang && upstreamReasons[e.ReasonCode] {
			unknown(e, "upstream_filter")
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
			// Judge at both threat extremes; only a routed set that
			// changes with the unknown verdict is honestly unknown.
			hi := event
			hi.Extra.GenAIThreatLevel = "Critical"
			keptHi, _ := applyRoutingExplainFor(cfg.Alerts.Routing, known, []models.Event{hi})
			if !sameSenderKeys(kept, keptHi) {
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
			out.SuppressedBy[suppressReason]++
		}
	}
	// Close whatever is still open at the window end: summaries that
	// would follow once it goes quiet count toward the preview.
	out.VisitSummaries += len(visits.flushExpiredMode(now.Add(24*time.Hour), false))
	out.IncidentSummaries += len(incidents.flushExpired(now.Add(24 * time.Hour)))
	if len(out.SuppressedBy) == 0 {
		out.SuppressedBy = nil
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
