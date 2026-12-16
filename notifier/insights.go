package notifier

import (
	"encoding/json"
	"math"
	"os"
	"path/filepath"
	"slices"
	"sort"
	"sync"
	"time"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
)

// Read-only ledger insights (r20): two questions the console could
// not answer from today's counters alone.
//
//   - "Is one person crossing several cameras ringing me over and
//     over?" Cross-camera grouping ships off by default and nothing
//     told the user it would help. Storm detection scans the
//     retained ledger for same-label bursts across >=3 cameras in
//     10 minutes on >=2 distinct days (grouping off only) and
//     suggests turning grouping on, with the fewer-rings number
//     from the real replay preview — never auto-enabling anything.
//     Dismissing silences the suggestion for a cooldown, recorded
//     in a data-dir state file (not config: no new config keys,
//     zero migration).
//   - "Is this channel reliable this week?" Per-profile delivery
//     success over the trailing 7 days from ledger deliveries,
//     with a sample guard: under 10 attempts the rate is withheld
//     and the sample size is shown instead of a fake percentage.

// ChannelRate7d is one profile's trailing-7-day delivery record.
type ChannelRate7d struct {
	Provider string `json:"provider"`
	Index    int    `json:"index"`
	Sent     int    `json:"sent"`
	Failed   int    `json:"failed"`
	Sample   int    `json:"sample"`
	// Rate is percent sent, present only when Sufficient.
	Rate       *int `json:"rate,omitempty"`
	Sufficient bool `json:"sufficient"`
	// MedianLatencyMs over sent deliveries with a recorded latency.
	MedianLatencyMs int64 `json:"median_latency_ms,omitempty"`
	// CoverageDays is how much of the 7-day window the retained
	// ledger actually covers (7 when it reaches past the window
	// start); CoverageTruncated marks the retention cap as the
	// reason it falls short, so "last 7 days" never overclaims.
	CoverageDays      float64 `json:"coverage_days"`
	CoverageTruncated bool    `json:"coverage_truncated,omitempty"`
}

// ledgerCoverage reports how many days of the trailing window
// ending at now the retained ledger covers, and whether the
// retention cap truncated it (ledger full and its oldest entry
// younger than the window start — the same judgement the replay
// preview makes). A young install with few entries covers less
// than the window without being truncated.
func ledgerCoverage(now time.Time, windowDays int) (days float64, truncated bool) {
	all := History()
	if len(all) == 0 {
		return 0, false
	}
	oldest := all[0].Time
	for _, e := range all {
		if e.Time.Before(oldest) {
			oldest = e.Time
		}
	}
	from := now.Add(-time.Duration(windowDays) * 24 * time.Hour)
	if !oldest.After(from) {
		return float64(windowDays), false
	}
	days = math.Round(now.Sub(oldest).Hours()/24*10) / 10
	if days < 0 {
		days = 0
	}
	return days, len(all) >= HistoryRetention()
}

const channelRateMinSample = 10

// ChannelRates7d aggregates ledger deliveries per profile over the
// trailing 7 days ending at now. Skipped deliveries (filtered /
// routed away) are not attempts and never count.
func ChannelRates7d(now time.Time) []ChannelRate7d {
	from := now.Add(-7 * 24 * time.Hour)
	type agg struct {
		sent, failed int
		latencies    []int64
	}
	byKey := map[string]*agg{}
	var keys []string
	for _, e := range History() {
		if e.Time.Before(from) || e.Time.After(now) || e.IsTest {
			continue
		}
		for _, d := range e.Deliveries {
			if d.Status != DeliverySent && d.Status != DeliveryFailed {
				continue
			}
			key := d.Provider + "#" + itoa(d.Index)
			a, ok := byKey[key]
			if !ok {
				a = &agg{}
				byKey[key] = a
				keys = append(keys, key)
			}
			if d.Status == DeliverySent {
				a.sent++
				if d.LatencyMs > 0 {
					a.latencies = append(a.latencies, d.LatencyMs)
				}
			} else {
				a.failed++
			}
		}
	}
	sort.Strings(keys)
	coverageDays, coverageTruncated := ledgerCoverage(now, 7)
	out := []ChannelRate7d{}
	for _, key := range keys {
		a := byKey[key]
		provider, index := splitSenderKey(key)
		r := ChannelRate7d{Provider: provider, Index: index,
			Sent: a.sent, Failed: a.failed, Sample: a.sent + a.failed,
			CoverageDays: coverageDays, CoverageTruncated: coverageTruncated}
		if r.Sample >= channelRateMinSample {
			rate := a.sent * 100 / r.Sample
			r.Rate = &rate
			r.Sufficient = true
		}
		if len(a.latencies) > 0 {
			sort.Slice(a.latencies, func(i, j int) bool { return a.latencies[i] < a.latencies[j] })
			r.MedianLatencyMs = a.latencies[len(a.latencies)/2]
		}
		out = append(out, r)
	}
	return out
}

func itoa(n int) string {
	if n == 0 {
		return "0"
	}
	neg := n < 0
	if neg {
		n = -n
	}
	var b []byte
	for n > 0 {
		b = append([]byte{byte('0' + n%10)}, b...)
		n /= 10
	}
	if neg {
		b = append([]byte{'-'}, b...)
	}
	return string(b)
}

func splitSenderKey(key string) (string, int) {
	for i := len(key) - 1; i >= 0; i-- {
		if key[i] == '#' {
			n := 0
			for _, c := range key[i+1:] {
				n = n*10 + int(c-'0')
			}
			return key[:i], n
		}
	}
	return key, 0
}

// StormSuggestion is the detected cross-camera burst pattern plus
// the replay estimate for turning grouping on.
type StormSuggestion struct {
	Detected bool     `json:"detected"`
	Label    string   `json:"label,omitempty"`
	Cameras  []string `json:"cameras,omitempty"`
	// BurstEntries rang inside qualifying bursts; Days is how many
	// distinct days they span; WindowMinutes is the burst window.
	BurstEntries  int `json:"burst_entries,omitempty"`
	Days          int `json:"days,omitempty"`
	WindowMinutes int `json:"window_minutes,omitempty"`
	// LessRings / Summaries / UsefulFolded come from replaying the
	// last 7 days with grouping on (the real gates, read-only).
	LessRings    int `json:"less_rings,omitempty"`
	Summaries    int `json:"summaries,omitempty"`
	UsefulFolded int `json:"useful_folded,omitempty"`
	// DismissedUntil is set while the dismissal cooldown runs; the
	// console hides the suggestion until then.
	DismissedUntil *time.Time `json:"dismissed_until,omitempty"`
	// CoverageDays / CoverageTruncated: how much of the 7-day scan
	// window the retained ledger actually covers, and whether the
	// retention cap cut it short (see ledgerCoverage).
	CoverageDays      float64 `json:"coverage_days"`
	CoverageTruncated bool    `json:"coverage_truncated,omitempty"`
}

const (
	stormWindow      = 10 * time.Minute
	stormMinCameras  = 3
	stormMinDays     = 2
	stormDismissFor  = 30 * 24 * time.Hour
	stormPreviewDays = 7
)

// DetectStorm scans the retained ledger for the burst pattern and,
// when found and grouping is off, estimates the grouping benefit by
// replay. Read-only: it never enables anything.
func DetectStorm(now time.Time) StormSuggestion {
	cfg := config.ConfigData
	coverageDays, coverageTruncated := ledgerCoverage(now, stormPreviewDays)
	if cfg.Alerts.General.IncidentGroupingOn() {
		return StormSuggestion{WindowMinutes: int(stormWindow / time.Minute),
			CoverageDays: coverageDays, CoverageTruncated: coverageTruncated}
	}
	labels := cfg.Alerts.General.IncidentLabels()
	from := now.Add(-stormPreviewDays * 24 * time.Hour)
	type ring struct {
		at     time.Time
		camera string
		label  string
	}
	var rings []ring
	for _, e := range History() {
		if e.Time.Before(from) || e.Time.After(now) || e.IsTest {
			continue
		}
		if KindOf(e) != KindAlert || len(e.Labels) == 0 || e.Camera == "" {
			continue
		}
		switch DecisionOf(e) {
		case DecisionSent, DecisionPartial:
		default:
			continue
		}
		if !slices.Contains(labels, e.Labels[0]) {
			continue
		}
		rings = append(rings, ring{at: e.Time, camera: e.Camera, label: e.Labels[0]})
	}
	sort.Slice(rings, func(i, j int) bool { return rings[i].at.Before(rings[j].at) })

	// Mark every ring that sits in a 10-minute window holding the
	// same label on >=3 distinct cameras.
	marked := make([]bool, len(rings))
	for i := range rings {
		cams := map[string]bool{}
		j := i
		for j < len(rings) && rings[j].label == rings[i].label &&
			!rings[j].at.After(rings[i].at.Add(stormWindow)) {
			cams[rings[j].camera] = true
			j++
		}
		if len(cams) >= stormMinCameras {
			for k := i; k < j; k++ {
				marked[k] = true
			}
		}
	}
	days := map[string]bool{}
	cameras := map[string]bool{}
	burst, label := 0, ""
	for i, r := range rings {
		if !marked[i] {
			continue
		}
		burst++
		label = r.label
		cameras[r.camera] = true
		days[r.at.Format("2006-01-02")] = true
	}
	out := StormSuggestion{WindowMinutes: int(stormWindow / time.Minute),
		CoverageDays: coverageDays, CoverageTruncated: coverageTruncated}
	if burst == 0 || len(days) < stormMinDays {
		return out
	}
	// Estimate with the real replay: same config, grouping on.
	proposed := cfg
	proposed.Alerts.General.IncidentGrouping.Enabled = models.BoolPtr(true)
	pv := ReplayPreviewAgainst(proposed, cfg, stormPreviewDays, now)
	if pv.IncidentFolded < 2 {
		// Bursts exist but grouping would barely fold anything
		// (e.g. cooldown already ate the repeats): suggesting it
		// would be nagging without a payoff.
		return out
	}
	out.Detected = true
	out.Label = label
	for c := range cameras {
		out.Cameras = append(out.Cameras, c)
	}
	sort.Strings(out.Cameras)
	out.BurstEntries = burst
	out.Days = len(days)
	out.LessRings = pv.IncidentFolded
	out.Summaries = pv.IncidentSummaries
	out.UsefulFolded = pv.UsefulSuppressed
	if until, ok := stormDismissedUntil(now); ok {
		out.DismissedUntil = &until
	}
	return out
}

// --- dismissal state (data-dir file, not config) ---

type insightsState struct {
	StormDismissedUntil time.Time `json:"storm_dismissed_until,omitempty"`
}

var (
	insightsMu     sync.Mutex
	insightsFile   string
	insightsCur    insightsState
	insightsLoaded bool
)

// SetInsightsStateFile wires persistence (DataDir/insights.json).
// The file is only created when the user dismisses the suggestion.
func SetInsightsStateFile(path string) {
	insightsMu.Lock()
	insightsFile = path
	insightsLoaded = false
	insightsMu.Unlock()
}

func loadInsightsLocked() {
	if insightsLoaded {
		return
	}
	insightsLoaded = true
	if insightsFile == "" {
		return
	}
	data, err := os.ReadFile(insightsFile)
	if err != nil {
		return
	}
	_ = json.Unmarshal(data, &insightsCur)
}

func saveInsightsLocked() {
	if insightsFile == "" {
		return
	}
	data, err := json.Marshal(insightsCur)
	if err != nil {
		return
	}
	if err := os.MkdirAll(filepath.Dir(insightsFile), 0o755); err != nil {
		return
	}
	tmp := insightsFile + ".tmp"
	if os.WriteFile(tmp, data, 0o600) == nil {
		_ = os.Rename(tmp, insightsFile)
	}
}

func stormDismissedUntil(now time.Time) (time.Time, bool) {
	insightsMu.Lock()
	defer insightsMu.Unlock()
	loadInsightsLocked()
	until := insightsCur.StormDismissedUntil
	return until, !until.IsZero() && now.Before(until)
}

// DismissStormSuggestion silences the storm suggestion for the
// cooldown and returns when it may reappear.
func DismissStormSuggestion(now time.Time) time.Time {
	insightsMu.Lock()
	defer insightsMu.Unlock()
	loadInsightsLocked()
	insightsCur.StormDismissedUntil = now.Add(stormDismissFor)
	saveInsightsLocked()
	return insightsCur.StormDismissedUntil
}

// UndismissStormSuggestion clears the dismissal (undo).
func UndismissStormSuggestion() {
	insightsMu.Lock()
	defer insightsMu.Unlock()
	loadInsightsLocked()
	insightsCur.StormDismissedUntil = time.Time{}
	saveInsightsLocked()
}
