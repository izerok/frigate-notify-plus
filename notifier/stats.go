package notifier

import (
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

// Statistics counters for the daily/weekly digest. History retention can be
// as low as 100 entries — far less than a busy week — so the digest does not
// aggregate history entries. Instead every recorded entry also increments an
// hourly counter bucket, persisted to $DATA_DIR/stats.json and kept for
// statsKeepDays. Buckets are keyed by local hour ("2006-01-02T15"), which
// makes both the 24-hour and 7-day windows exact to the hour.

const statsKeepDays = 90

type statsBucket struct {
	Total     int            `json:"total"`
	ByResult  map[string]int `json:"by_result,omitempty"`
	ByCamera  map[string]int `json:"by_camera,omitempty"`
	ByChannel map[string]int `json:"by_channel,omitempty"`
	ByReason  map[string]int `json:"by_reason,omitempty"`
}

var (
	statsMu      sync.Mutex
	statsBuckets = map[string]*statsBucket{}
	statsFile    string
	// statsSince is when counting started (earliest bucket hour, or process
	// start when no file exists yet) so a digest can say when its window is
	// only partially covered.
	statsSince time.Time
)

// SetStatsFile enables counter persistence and loads existing buckets. Call
// before anything records history (main does it next to SetHistoryFile).
// A missing/corrupt file starts empty and never fails startup.
func SetStatsFile(path string) {
	statsMu.Lock()
	defer statsMu.Unlock()
	statsFile = path
	statsBuckets = map[string]*statsBucket{}
	statsSince = time.Now()
	if path == "" {
		return
	}
	data, err := os.ReadFile(path)
	if err != nil {
		if !os.IsNotExist(err) {
			log.Warn().Err(err).Msgf("Cannot read stats file %q, starting empty", path)
		}
		return
	}
	var loaded map[string]*statsBucket
	if err := json.Unmarshal(data, &loaded); err != nil {
		log.Warn().Err(err).Msgf("Cannot parse stats file %q, starting empty", path)
		return
	}
	statsBuckets = loaded
	for key := range loaded {
		if t, err := time.ParseInLocation("2006-01-02T15", key, time.Local); err == nil {
			if statsSince.IsZero() || t.Before(statsSince) {
				statsSince = t
			}
		}
	}
	pruneStatsLocked(time.Now())
	log.Info().Msgf("Loaded %d hourly stats buckets from %q", len(statsBuckets), path)
}

func bucketKey(t time.Time) string {
	return t.Format("2006-01-02T15")
}

// recordStats increments the counters for one history entry. Called from
// prependHistory; test notifications are excluded so console test sends do
// not skew the digest.
func recordStats(entry HistoryEntry) {
	if entry.IsTest || entry.Held || entry.Kind == KindAction || entry.Kind == KindRedelivery {
		return
	}
	statsMu.Lock()
	defer statsMu.Unlock()
	key := bucketKey(entry.Time)
	b := statsBuckets[key]
	if b == nil {
		b = &statsBucket{}
		statsBuckets[key] = b
	}
	b.Total++
	if b.ByResult == nil {
		b.ByResult = map[string]int{}
	}
	b.ByResult[ResultOf(entry)]++
	if entry.ReasonCode != "" {
		if b.ByReason == nil {
			b.ByReason = map[string]int{}
		}
		b.ByReason[entry.ReasonCode]++
	}
	if entry.Camera != "" {
		if b.ByCamera == nil {
			b.ByCamera = map[string]int{}
		}
		b.ByCamera[entry.Camera]++
	}
	for _, p := range entry.Providers {
		if b.ByChannel == nil {
			b.ByChannel = map[string]int{}
		}
		b.ByChannel[p]++
	}
	if statsSince.IsZero() || entry.Time.Before(statsSince) {
		statsSince = entry.Time
	}
	pruneStatsLocked(entry.Time)
	saveStatsLocked()
}

func pruneStatsLocked(now time.Time) {
	cutoff := bucketKey(now.AddDate(0, 0, -statsKeepDays))
	for key := range statsBuckets {
		if key < cutoff {
			delete(statsBuckets, key)
		}
	}
}

func saveStatsLocked() {
	if statsFile == "" {
		return
	}
	data, err := json.Marshal(statsBuckets)
	if err != nil {
		log.Warn().Err(err).Msg("Cannot encode stats counters")
		return
	}
	if err := os.MkdirAll(filepath.Dir(statsFile), 0o755); err != nil {
		log.Warn().Err(err).Msgf("Cannot create stats directory for %q", statsFile)
		return
	}
	tmp := statsFile + ".tmp"
	if err := os.WriteFile(tmp, data, 0o644); err != nil {
		log.Warn().Err(err).Msgf("Cannot write stats file %q", tmp)
		return
	}
	if err := os.Rename(tmp, statsFile); err != nil {
		log.Warn().Err(err).Msgf("Cannot replace stats file %q", statsFile)
		os.Remove(tmp)
	}
}

// StatsAggregate is the digest aggregation over a window.
type StatsAggregate struct {
	From       time.Time
	To         time.Time
	Total      int
	ByResult   map[string]int
	ByCamera   map[string]int
	ByChannel  map[string]int
	ByReason   map[string]int
	ByHour     [24]int // local hour of day, for the busiest-hours line
	Covered    bool    // counting covered the whole window
	Since      time.Time
	Failures   []HistoryEntry // recent failed entries inside the window
	HasFailure bool
}

// AggregateStats sums the hourly buckets in [from, to] and collects recent
// failure highlights from retained history.
func AggregateStats(from, to time.Time) StatsAggregate {
	agg := StatsAggregate{
		From: from, To: to,
		ByResult: map[string]int{}, ByCamera: map[string]int{}, ByChannel: map[string]int{}, ByReason: map[string]int{},
	}
	statsMu.Lock()
	agg.Since = statsSince
	agg.Covered = !statsSince.IsZero() && !statsSince.After(from)
	for key, b := range statsBuckets {
		t, err := time.ParseInLocation("2006-01-02T15", key, time.Local)
		if err != nil {
			continue
		}
		// Bucket covers [t, t+1h); include it when it overlaps the window.
		if !t.Before(to) || !t.Add(time.Hour).After(from) {
			continue
		}
		agg.Total += b.Total
		agg.ByHour[t.Hour()] += b.Total
		for k, v := range b.ByResult {
			agg.ByResult[k] += v
		}
		for k, v := range b.ByCamera {
			agg.ByCamera[k] += v
		}
		for k, v := range b.ByChannel {
			agg.ByChannel[k] += v
		}
		for k, v := range b.ByReason {
			agg.ByReason[k] += v
		}
	}
	statsMu.Unlock()

	for _, e := range History() {
		if e.Time.Before(from) || e.Time.After(to) || e.IsTest {
			continue
		}
		if ResultOf(e) == ResultFailed {
			agg.HasFailure = true
			if len(agg.Failures) < 3 {
				agg.Failures = append(agg.Failures, e)
			}
		}
	}
	return agg
}

// digestWindow returns the [from, to] a digest firing at now covers.
func digestWindow(frequency string, now time.Time) (time.Time, time.Time) {
	if frequency == "weekly" {
		return now.AddDate(0, 0, -7), now
	}
	return now.Add(-24 * time.Hour), now
}

func topCounts(m map[string]int, n int) []string {
	type kv struct {
		k string
		v int
	}
	var list []kv
	for k, v := range m {
		list = append(list, kv{k, v})
	}
	sort.Slice(list, func(i, j int) bool {
		if list[i].v != list[j].v {
			return list[i].v > list[j].v
		}
		return list[i].k < list[j].k
	})
	if len(list) > n {
		list = list[:n]
	}
	out := make([]string, len(list))
	for i, e := range list {
		out[i] = fmt.Sprintf("%s %d", e.k, e.v)
	}
	return out
}

// BuildStatsDigest renders the digest text for the configured frequency at
// now, in the configured notification language; channel/camera names
// are user data.
func BuildStatsDigest(frequency string, now time.Time) string {
	return buildStatsDigestLang(frequency, now, notifyLang())
}

func buildStatsDigestLang(frequency string, now time.Time, lang string) string {
	from, to := digestWindow(frequency, now)
	period := pick(lang, "过去 24 小时", "last 24 hours")
	if frequency == "weekly" {
		period = pick(lang, "过去 7 天", "last 7 days")
	}
	return buildStatsDigestWindowLang(from, to, period, lang)
}

// buildStatsDigestWindow renders the statistics digest for an arbitrary
// window (the GenAI digest fallback uses the schedule's own window, so
// the fallback text covers exactly the period the digest promised).
func buildStatsDigestWindow(from, to time.Time, period string) string {
	return buildStatsDigestWindowLang(from, to, period, notifyLang())
}

func buildStatsDigestWindowLang(from, to time.Time, period, lang string) string {
	agg := AggregateStats(from, to)
	var b strings.Builder
	fmt.Fprintf(&b, pick(lang, "📊 通知统计（%s，%s – %s）\n", "📊 Notification statistics (%s, %s – %s)\n"), period,
		from.Format("01-02 15:04"), to.Format("01-02 15:04"))
	if agg.Total == 0 {
		b.WriteString(pick(lang, "这段时间没有通知记录。", "No notifications in this period."))
	} else {
		fmt.Fprintf(&b, pick(lang, "共 %d 条：已发送 %d · 失败 %d · 已静默 %d · 已过滤 %d\n",
			"%d total: %d sent · %d failed · %d muted · %d filtered\n"),
			agg.Total, agg.ByResult[ResultSent], agg.ByResult[ResultFailed],
			agg.ByResult[ResultMuted], agg.ByResult[ResultFiltered])
		if reasons := topReasonLabelsLang(agg.ByReason, 3, lang); len(reasons) > 0 {
			fmt.Fprintf(&b, pick(lang, "抑制/失败主因：%s\n", "Top suppression/failure reasons: %s\n"), strings.Join(reasons, " · "))
		}
		if cams := topCountsLang(agg.ByCamera, 5, lang); len(cams) > 0 {
			fmt.Fprintf(&b, pick(lang, "相机排行：%s\n", "Top cameras: %s\n"), strings.Join(cams, " · "))
		}
		if chans := topCounts(agg.ByChannel, 5); len(chans) > 0 {
			fmt.Fprintf(&b, pick(lang, "渠道投递：%s\n", "Channel deliveries: %s\n"), strings.Join(chans, " · "))
		}
		// Busiest hours (top 3 with any activity).
		type hv struct{ h, v int }
		var hours []hv
		for h, v := range agg.ByHour {
			if v > 0 {
				hours = append(hours, hv{h, v})
			}
		}
		sort.Slice(hours, func(i, j int) bool {
			if hours[i].v != hours[j].v {
				return hours[i].v > hours[j].v
			}
			return hours[i].h < hours[j].h
		})
		if len(hours) > 3 {
			hours = hours[:3]
		}
		if len(hours) > 0 {
			parts := make([]string, len(hours))
			for i, e := range hours {
				parts[i] = fmt.Sprintf(pick(lang, "%02d:00 %d 条", "%02d:00 %d"), e.h, e.v)
			}
			fmt.Fprintf(&b, pick(lang, "最忙时段：%s\n", "Busiest hours: %s\n"), strings.Join(parts, " · "))
		}
		if len(agg.Failures) > 0 {
			b.WriteString(pick(lang, "最近失败：\n", "Recent failures:\n"))
			for _, e := range agg.Failures {
				title := e.GenAITitle
				if title == "" {
					title = e.Description
				}
				if title == "" {
					title = pick(lang, "通知", "Notification")
				}
				fmt.Fprintf(&b, pick(lang, "· %s %s %s（%s）\n", "· %s %s %s (%s)\n"), e.Time.Format("01-02 15:04"), cameraLabelLang(e.Camera, lang), title, detailTextLang(e, lang))
			}
		}
	}
	if !agg.Covered && !agg.Since.IsZero() {
		fmt.Fprintf(&b, pick(lang, "（统计自 %s 起，窗口前段无数据）", "(Statistics start %s; no data for the earlier part of the window)"), agg.Since.Format("01-02 15:04"))
	}
	return strings.TrimRight(b.String(), "\n")
}

// statsDigestDue reports whether the digest should fire at now given the
// date (YYYY-MM-DD) it last fired. Weekly also requires the weekday match.
func statsDigestDue(d models.StatsDigest, now time.Time, lastFired string) bool {
	if !models.DerefBool(d.Enabled, false) {
		return false
	}
	hour, minute, err := config.ParseScheduleTime(d.Time)
	if err != nil || now.Hour() != hour || now.Minute() != minute {
		return false
	}
	if d.Frequency == "weekly" && int(now.Weekday()) != models.DerefInt(d.Weekday, 1) {
		return false
	}
	return lastFired != now.Format("2006-01-02")
}

// RunStatsDigest builds and dispatches the digest now through the scheduled
// summary path (scheduled-kind switches and hourly cap apply, recorded in
// history). Returns the provider names it was sent to.
func RunStatsDigest() []string {
	d := config.ConfigData.Alerts.General.StatsDigest
	frequency := d.Frequency
	if frequency == "" {
		frequency = "daily"
	}
	now := time.Now()
	text := BuildStatsDigest(frequency, now)
	label := "统计摘要 " + map[string]string{"daily": "每日", "weekly": "每周"}[frequency]
	event := summaryEvent(text, now)
	event.Extra.GenAITitle = pick(notifyLang(), "通知统计", "Notification statistics")
	return dispatchSummaryCoded(event, d.Targets, label,
		map[string]string{"digest_source": DigestSourceStats},
		"summary_stats", map[string]string{"frequency": frequency},
		"stats_title", nil)
}

// PreviewStatsDigest returns the digest text without sending it, in
// the console UI language (lang; empty means the configured language).
func PreviewStatsDigest(lang string) string {
	d := config.ConfigData.Alerts.General.StatsDigest
	frequency := d.Frequency
	if frequency == "" {
		frequency = "daily"
	}
	if lang == "" {
		lang = notifyLang()
	}
	return buildStatsDigestLang(frequency, time.Now(), lang)
}
