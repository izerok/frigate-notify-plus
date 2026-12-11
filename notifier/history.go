package notifier

import (
	"bufio"
	"encoding/json"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"sync"
	"time"

	"github.com/rs/zerolog/log"

	"github.com/izerok/frigate-notify-plus/models"
)

// DefaultHistoryRetention is the history size kept when the config does not
// set alerts.general.history_retention (the pre-v0.2.0 fixed cap).
const DefaultHistoryRetention = 100

// History retention bounds enforced by config validation.
const (
	MinHistoryRetention = 100
	MaxHistoryRetention = 5000
)

// maxHistoryFileLines bounds the on-disk history file between compactions:
// once the file holds more than retention+historyCompactionSlack lines it is
// rewritten from the in-memory buffer.
const historyCompactionSlack = 1000

// History result categories, as filtered on the console history page.
const (
	ResultSent     = "sent"
	ResultFailed   = "failed"
	ResultMuted    = "muted"
	ResultFiltered = "filtered"
)

// HistoryEntry is one dispatched notification as shown on the Web UI history page.
type HistoryEntry struct {
	Time          time.Time `json:"time"`
	EventID       string    `json:"event_id,omitempty"`
	ReviewID      string    `json:"review_id,omitempty"`
	Camera        string    `json:"camera"`
	Labels        []string  `json:"labels,omitempty"`
	GenAITitle    string    `json:"genai_title,omitempty"`
	GenAISummary  string    `json:"genai_summary,omitempty"`
	GenAIThreat   string    `json:"genai_threat,omitempty"`
	Description   string    `json:"description,omitempty"`
	Providers     []string  `json:"providers,omitempty"`
	IsGenAIUpdate bool      `json:"is_genai_update,omitempty"`
	IsTest        bool      `json:"is_test,omitempty"`
	// Held marks the "waiting for GenAI" entry recorded when a
	// send_after_genai profile holds its notification. It is a state
	// note, not a dispatch: the stats counters skip it, and the eventual
	// release/timeout entry records the actual send.
	Held bool `json:"held,omitempty"`
	OK   bool `json:"ok"`
	// Result is the console filter category (sent/failed/muted/filtered).
	// Entries recorded before v0.2.0 lack it; ResultOf derives it then.
	Result string `json:"result,omitempty"`
	Detail string `json:"detail,omitempty"`
}

var (
	historyMu      sync.Mutex
	historyEntries []HistoryEntry

	// historyFile is the JSON Lines file entries are appended to, one per
	// line, when persistence is enabled (SetHistoryFile). Empty means
	// in-memory only, as before. historyFileLines counts the lines
	// currently in the file, for the compaction bound.
	historyFile      string
	historyFileLines int

	// historyRetention caps the in-memory buffer (and, via compaction, the
	// file). Set from config at startup and on every config reload.
	historyRetention = DefaultHistoryRetention
)

// SetHistoryFile enables on-disk persistence: every recorded entry is
// appended to path as one JSON line, and any existing file is loaded into
// the in-memory buffer (newest 100). A missing file is normal on first run;
// corrupt lines are skipped and never fail startup. Pass "" to disable
// persistence again. Loading replaces whatever the in-memory buffer held,
// so call this before anything records history (main does it at startup).
func SetHistoryFile(path string) {
	historyMu.Lock()
	defer historyMu.Unlock()
	historyFile = path
	historyFileLines = 0
	if path == "" {
		return
	}
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		log.Warn().Err(err).Msgf("Cannot create history directory for %q, history stays in memory only", path)
		historyFile = ""
		return
	}
	loadHistoryFileLocked()
}

// loadHistoryFileLocked reads the history file into the in-memory buffer,
// newest first. Callers must hold historyMu and have set historyFile.
func loadHistoryFileLocked() {
	f, err := os.Open(historyFile)
	if err != nil {
		if !os.IsNotExist(err) {
			log.Warn().Err(err).Msgf("Cannot open history file %q, starting with empty history", historyFile)
		}
		return
	}
	defer f.Close()

	// The file is chronological (oldest first); collect the valid lines,
	// then keep the newest historyRetention.
	var entries []HistoryEntry
	scanner := bufio.NewScanner(f)
	scanner.Buffer(make([]byte, 0, 64*1024), 1024*1024)
	for scanner.Scan() {
		historyFileLines++
		line := strings.TrimSpace(scanner.Text())
		if line == "" {
			continue
		}
		var e HistoryEntry
		if err := json.Unmarshal([]byte(line), &e); err != nil {
			continue // corrupt line: skip, never fail startup
		}
		entries = append(entries, e)
	}
	if err := scanner.Err(); err != nil {
		log.Warn().Err(err).Msgf("Error reading history file %q, keeping what was loaded", historyFile)
	}
	if len(entries) > historyRetention {
		entries = entries[len(entries)-historyRetention:]
	}
	historyEntries = nil
	for i := len(entries) - 1; i >= 0; i-- {
		historyEntries = append(historyEntries, entries[i])
	}
	if len(historyEntries) > 0 {
		log.Info().Msgf("Loaded %d history entries from %q", len(historyEntries), historyFile)
	}
}

// appendHistoryLocked appends one entry to the history file, then compacts
// the file when it passes the line bound. Callers must hold historyMu.
// A failed append only warns: persistence must never break a notification.
func appendHistoryLocked(entry HistoryEntry) {
	if historyFile == "" {
		return
	}
	line, err := json.Marshal(entry)
	if err != nil {
		log.Warn().Err(err).Msg("Cannot encode history entry, skipping disk append")
		return
	}
	f, err := os.OpenFile(historyFile, os.O_CREATE|os.O_APPEND|os.O_WRONLY, 0o644)
	if err != nil {
		log.Warn().Err(err).Msgf("Cannot append to history file %q", historyFile)
		return
	}
	if _, err := f.Write(append(line, '\n')); err != nil {
		log.Warn().Err(err).Msgf("Cannot write history file %q", historyFile)
		f.Close()
		return
	}
	f.Close()
	historyFileLines++
	if historyFileLines > historyRetention+historyCompactionSlack {
		compactHistoryFileLocked()
	}
}

// compactHistoryFileLocked rewrites the history file from the in-memory
// buffer (oldest first), via a temp file + rename so a crash mid-rewrite
// never loses the whole file. Callers must hold historyMu.
func compactHistoryFileLocked() {
	tmp := historyFile + ".tmp"
	f, err := os.Create(tmp)
	if err != nil {
		log.Warn().Err(err).Msgf("Cannot compact history file %q", historyFile)
		return
	}
	lines := 0
	ok := true
	for i := len(historyEntries) - 1; i >= 0; i-- {
		line, err := json.Marshal(historyEntries[i])
		if err != nil {
			continue
		}
		if _, err := f.Write(append(line, '\n')); err != nil {
			log.Warn().Err(err).Msgf("Cannot write compacted history file %q", tmp)
			ok = false
			break
		}
		lines++
	}
	if err := f.Close(); err != nil {
		log.Warn().Err(err).Msgf("Cannot close compacted history file %q", tmp)
		ok = false
	}
	if !ok {
		os.Remove(tmp)
		return
	}
	if err := os.Rename(tmp, historyFile); err != nil {
		log.Warn().Err(err).Msgf("Cannot replace history file %q", historyFile)
		os.Remove(tmp)
		return
	}
	historyFileLines = lines
}

// prependHistory adds one entry at the front, newest first, trimming to the
// ring-buffer cap, and appends it to the history file when persistence is on.
func prependHistory(entry HistoryEntry) {
	historyMu.Lock()
	defer historyMu.Unlock()
	if entry.Result == "" {
		entry.Result = ResultOf(entry)
	}
	historyEntries = append([]HistoryEntry{entry}, historyEntries...)
	if len(historyEntries) > historyRetention {
		historyEntries = historyEntries[:historyRetention]
	}
	appendHistoryLocked(entry)
	recordStats(entry)
}

// labelsOf collects the label/sublabel chips for an entry.
func labelsOf(event models.Event) []string {
	labels := []string{}
	if event.Label != "" {
		labels = append(labels, event.Label)
	}
	if event.SubLabel != "" {
		labels = append(labels, event.SubLabel)
	}
	return labels
}

// RecordHistory prepends one entry for a dispatched alert. GenAI updates are
// recorded as their own entry so the history shows the initial alert and the
// updated text as two rows. With a data directory set, the entry is also
// appended to $DATA_DIR/history.jsonl and survives restarts; without one,
// history lives only in memory and clears on restart, as before.
func RecordHistory(event models.Event, providers []string, isGenAIUpdate bool, isTest bool) {
	detail := strings.Join(providers, ", ")
	if isGenAIUpdate {
		detail += " · GenAI update"
	}
	if isTest {
		detail += " · test"
	}
	entry := HistoryEntry{
		Time:          time.Now(),
		EventID:       event.ID,
		ReviewID:      event.Extra.ReviewID,
		Camera:        event.Camera,
		Labels:        labelsOf(event),
		GenAITitle:    event.Extra.GenAITitle,
		GenAISummary:  event.Extra.GenAISummary,
		GenAIThreat:   event.Extra.GenAIThreatLevel,
		Description:   event.Extra.Description,
		Providers:     providers,
		IsGenAIUpdate: isGenAIUpdate,
		IsTest:        isTest,
		OK:            len(providers) > 0,
		Result:        resultForProviders(providers),
		Detail:        detail,
	}
	prependHistory(entry)
}

// RecordHeldHistory records one phase of a send_after_genai hold:
// "held" when the notification starts waiting for GenAI (state note,
// Held=true, providers are the waiting profiles), "released" when the
// GenAI metadata arrived and the single enriched notification went out,
// "timeout" when the wait bound expired and it went out without GenAI
// content, and "dropped" when a switch/mute re-check at send time
// suppressed it (result carries the reason category).
func RecordHeldHistory(event models.Event, providers []string, phase string) {
	detail := strings.Join(providers, ", ")
	if detail != "" {
		detail += " · "
	}
	entry := HistoryEntry{
		Time:          time.Now(),
		EventID:       event.ID,
		ReviewID:      event.Extra.ReviewID,
		Camera:        event.Camera,
		Labels:        labelsOf(event),
		GenAITitle:    event.Extra.GenAITitle,
		GenAISummary:  event.Extra.GenAISummary,
		GenAIThreat:   event.Extra.GenAIThreatLevel,
		Description:   event.Extra.Description,
		Providers:     providers,
		IsGenAIUpdate: phase == "released",
		OK:            len(providers) > 0,
		Result:        resultForProviders(providers),
	}
	switch phase {
	case "held":
		entry.Held = true
		entry.Detail = detail + "等待 GenAI 生成后发送"
	case "released":
		entry.Detail = detail + "GenAI 生成后发送"
	case "timeout":
		entry.Detail = detail + "GenAI 等待超时，已直接发送"
	case "dropped":
		entry.OK = false
		entry.Result = ResultFiltered
		entry.Detail = detail + "GenAI 等待后未发送（开关/静音/渠道已关闭）"
	}
	prependHistory(entry)
}

// RecordMutedDrop prepends one entry for an alert dropped because its
// camera is muted. The entry is a failure (OK=false) whose detail names the
// time the mute lifts; no providers are listed.
func RecordMutedDrop(event models.Event, until time.Time) {
	entry := HistoryEntry{
		Time:          time.Now(),
		EventID:       event.ID,
		ReviewID:      event.Extra.ReviewID,
		Camera:        event.Camera,
		Labels:        labelsOf(event),
		GenAITitle:    event.Extra.GenAITitle,
		GenAISummary:  event.Extra.GenAISummary,
		GenAIThreat:   event.Extra.GenAIThreatLevel,
		Description:   event.Extra.Description,
		Providers:     nil,
		IsGenAIUpdate: event.Extra.IsGenAIUpdate,
		IsTest:        false,
		OK:            false,
		Result:        ResultMuted,
		Detail:        "已静音至 " + until.Format("15:04"),
	}
	prependHistory(entry)
}

// RecordSwitchOffDrop prepends one entry for an alert dropped because a
// control switch (global or per-camera) is OFF. Like a mute drop it does
// not consume cooldown or stamp LastNotification; no providers are listed.
func RecordSwitchOffDrop(event models.Event, detail string) {
	entry := HistoryEntry{
		Time:          time.Now(),
		EventID:       event.ID,
		ReviewID:      event.Extra.ReviewID,
		Camera:        event.Camera,
		Labels:        labelsOf(event),
		GenAITitle:    event.Extra.GenAITitle,
		GenAISummary:  event.Extra.GenAISummary,
		GenAIThreat:   event.Extra.GenAIThreatLevel,
		Description:   event.Extra.Description,
		Providers:     nil,
		IsGenAIUpdate: event.Extra.IsGenAIUpdate,
		IsTest:        false,
		OK:            false,
		Result:        ResultFiltered,
		Detail:        detail,
	}
	prependHistory(entry)
}

// RecordCapDrop prepends one entry for an alert dropped by the hourly
// notification cap. The entry is a failure (OK=false); no providers are listed.
func RecordCapDrop(event models.Event) {
	entry := HistoryEntry{
		Time:          time.Now(),
		EventID:       event.ID,
		ReviewID:      event.Extra.ReviewID,
		Camera:        event.Camera,
		Labels:        labelsOf(event),
		GenAITitle:    event.Extra.GenAITitle,
		GenAISummary:  event.Extra.GenAISummary,
		GenAIThreat:   event.Extra.GenAIThreatLevel,
		Description:   event.Extra.Description,
		Providers:     nil,
		IsGenAIUpdate: event.Extra.IsGenAIUpdate,
		IsTest:        false,
		OK:            false,
		Result:        ResultFiltered,
		Detail:        "已达每小时上限",
	}
	prependHistory(entry)
}

// RecordEscalationHistory prepends one entry for a GenAI escalation alert: a
// fresh message sent to escalation targets when a GenAI update reaches a
// rule's MinThreat. With no providers the entry is a failure (OK=false),
// e.g. when the escalation was dropped by the hourly cap.
func RecordEscalationHistory(event models.Event, providers []string) {
	detail := strings.Join(providers, ", ")
	if detail != "" {
		detail += " · "
	}
	detail += "GenAI 升级提醒"
	entry := HistoryEntry{
		Time:          time.Now(),
		EventID:       event.ID,
		ReviewID:      event.Extra.ReviewID,
		Camera:        event.Camera,
		Labels:        labelsOf(event),
		GenAITitle:    event.Extra.GenAITitle,
		GenAISummary:  event.Extra.GenAISummary,
		GenAIThreat:   event.Extra.GenAIThreatLevel,
		Description:   event.Extra.Description,
		Providers:     providers,
		IsGenAIUpdate: false,
		IsTest:        false,
		OK:            len(providers) > 0,
		Result:        resultForProviders(providers),
		Detail:        detail,
	}
	prependHistory(entry)
}

// RecordScheduledSummary prepends one entry for a GenAI summary (scheduled
// or idle-triggered). The summary covers all cameras, so Camera reads
// "全部相机". The label names the kind, e.g. "定时总结 今天" or "活动总结".
// With no providers the entry is a failure (OK=false), e.g. when the summary
// was dropped by the hourly cap (the caller appends the reason to label).
func RecordScheduledSummary(event models.Event, providers []string, label string) {
	detail := strings.Join(providers, ", ")
	if detail != "" {
		detail += " · "
	}
	detail += label
	entry := HistoryEntry{
		Time:          time.Now(),
		EventID:       event.ID,
		ReviewID:      event.Extra.ReviewID,
		Camera:        "全部相机",
		Labels:        labelsOf(event),
		GenAITitle:    event.Extra.GenAITitle,
		GenAISummary:  event.Extra.GenAISummary,
		GenAIThreat:   event.Extra.GenAIThreatLevel,
		Description:   event.Extra.Description,
		Providers:     providers,
		IsGenAIUpdate: false,
		IsTest:        false,
		OK:            len(providers) > 0,
		Result:        resultForProviders(providers),
		Detail:        detail,
	}
	prependHistory(entry)
}

// RecordSystemAlert prepends one entry for a disconnect/recovery system
// alert. Camera is the affected camera when the alert is about one, else
// "全部相机". With no providers the entry is a failure (OK=false), e.g.
// when the global switch dropped it (reason appended to label).
func RecordSystemAlert(event models.Event, providers []string, label string) {
	detail := strings.Join(providers, ", ")
	if detail != "" {
		detail += " · "
	}
	detail += label
	camera := event.Camera
	if camera == "" {
		camera = "全部相机"
	}
	entry := HistoryEntry{
		Time:         time.Now(),
		Camera:       camera,
		GenAITitle:   event.Extra.GenAITitle,
		GenAISummary: event.Extra.GenAISummary,
		Providers:    providers,
		OK:           len(providers) > 0,
		Result:       resultForProviders(providers),
		Detail:       detail,
	}
	prependHistory(entry)
}

// History returns a copy of the recorded entries, newest first.
func History() []HistoryEntry {
	historyMu.Lock()
	defer historyMu.Unlock()
	out := make([]HistoryEntry, len(historyEntries))
	copy(out, historyEntries)
	return out
}

// ClearHistory empties the recorded entries. Used by tests.
func ClearHistory() {
	historyMu.Lock()
	defer historyMu.Unlock()
	historyEntries = nil
}

// resultForProviders is the result category of a dispatched entry: sent when
// at least one provider was targeted, failed when none was.
func resultForProviders(providers []string) string {
	if len(providers) > 0 {
		return ResultSent
	}
	return ResultFailed
}

// ResultOf returns the entry's result category, deriving it for entries
// recorded before the Result field existed (same rules the console used
// client-side: switch-off counts as muted there, filtered here only when the
// detail says so; new entries always carry an explicit Result).
func ResultOf(e HistoryEntry) string {
	if e.Result != "" {
		return e.Result
	}
	if e.OK {
		return ResultSent
	}
	d := e.Detail
	dl := strings.ToLower(d)
	switch {
	case strings.Contains(d, "已静音") || strings.Contains(d, "冷却") ||
		strings.Contains(dl, "muted") || strings.Contains(dl, "cooldown") ||
		strings.Contains(dl, "cooled down"):
		return ResultMuted
	case strings.Contains(d, "过滤") || strings.Contains(dl, "filtered") ||
		strings.Contains(d, "通知已关闭") || strings.Contains(d, "已达每小时上限"):
		return ResultFiltered
	default:
		return ResultFailed
	}
}

// SetHistoryRetention applies the configured retention (clamped to the
// validated bounds): the in-memory buffer is trimmed immediately and the
// file compacted so the smaller bound holds on disk too. Growing the bound
// only affects future entries — trimmed history is not recoverable.
func SetHistoryRetention(n int) {
	if n < MinHistoryRetention {
		n = MinHistoryRetention
	}
	if n > MaxHistoryRetention {
		n = MaxHistoryRetention
	}
	historyMu.Lock()
	defer historyMu.Unlock()
	historyRetention = n
	if len(historyEntries) > n {
		historyEntries = historyEntries[:n]
	}
	if historyFile != "" && historyFileLines > n {
		compactHistoryFileLocked()
	}
}

// HistoryRetention returns the retention currently in force.
func HistoryRetention() int {
	historyMu.Lock()
	defer historyMu.Unlock()
	return historyRetention
}

// HistoryQuery filters history server-side. Empty fields match everything;
// From/To bound entry time inclusively (zero = unbounded). Limit <= 0 means
// all matches; Offset skips that many newest matches first.
type HistoryQuery struct {
	Camera  string
	Result  string
	Channel string
	Search  string
	From    time.Time
	To      time.Time
	Limit   int
	Offset  int
}

// HistoryPage is one filtered page plus the facet values the console filter
// dropdowns need (all cameras/channels present in retained history).
type HistoryPage struct {
	Entries   []HistoryEntry
	Total     int
	Cameras   []string
	Providers []string
	Retention int
}

func (q HistoryQuery) matches(e HistoryEntry) bool {
	if q.Camera != "" && e.Camera != q.Camera {
		return false
	}
	if q.Result != "" && ResultOf(e) != q.Result {
		return false
	}
	if q.Channel != "" {
		found := false
		for _, p := range e.Providers {
			if p == q.Channel {
				found = true
				break
			}
		}
		if !found {
			return false
		}
	}
	if !q.From.IsZero() && e.Time.Before(q.From) {
		return false
	}
	if !q.To.IsZero() && e.Time.After(q.To) {
		return false
	}
	if q.Search != "" {
		hay := strings.ToLower(strings.Join([]string{
			e.GenAITitle, e.GenAISummary, e.Description, e.Detail, e.Camera,
			strings.Join(e.Labels, " "), strings.Join(e.Providers, " "),
		}, " "))
		if !strings.Contains(hay, strings.ToLower(q.Search)) {
			return false
		}
	}
	return true
}

// QueryHistory returns the filtered, paginated history (newest first).
// Entries in the page carry their derived Result so old entries filter and
// render identically to new ones.
func QueryHistory(q HistoryQuery) HistoryPage {
	historyMu.Lock()
	defer historyMu.Unlock()
	page := HistoryPage{Retention: historyRetention}
	camSeen := map[string]bool{}
	provSeen := map[string]bool{}
	var matched []HistoryEntry
	for _, e := range historyEntries {
		if e.Camera != "" && !camSeen[e.Camera] {
			camSeen[e.Camera] = true
			page.Cameras = append(page.Cameras, e.Camera)
		}
		for _, p := range e.Providers {
			if !provSeen[p] {
				provSeen[p] = true
				page.Providers = append(page.Providers, p)
			}
		}
		if q.matches(e) {
			e.Result = ResultOf(e)
			matched = append(matched, e)
		}
	}
	sort.Strings(page.Cameras)
	sort.Strings(page.Providers)
	page.Total = len(matched)
	if q.Offset > 0 {
		if q.Offset >= len(matched) {
			matched = nil
		} else {
			matched = matched[q.Offset:]
		}
	}
	if q.Limit > 0 && len(matched) > q.Limit {
		matched = matched[:q.Limit]
	}
	page.Entries = matched
	if page.Entries == nil {
		page.Entries = []HistoryEntry{}
	}
	if page.Cameras == nil {
		page.Cameras = []string{}
	}
	if page.Providers == nil {
		page.Providers = []string{}
	}
	return page
}
