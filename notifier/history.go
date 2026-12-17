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

// DefaultHistoryRetention is the ledger size kept when the config sets
// neither alerts.general.ledger_retention nor the legacy
// alerts.general.history_retention. The ledger records suppressions as
// well as sends, so the default is larger than the pre-ledger 100.
const DefaultHistoryRetention = 2000

// History retention bounds enforced by config validation.
const (
	MinHistoryRetention = 100
	MaxHistoryRetention = 20000
)

// maxHistoryFileLines bounds the on-disk history file between compactions:
// once the file holds more than retention+historyCompactionSlack lines it is
// rewritten from the in-memory buffer.
const historyCompactionSlack = 1000

// History result categories, as filtered on the console history page.
const (
	ResultSent     = "sent"
	ResultPartial  = "partial"
	ResultFailed   = "failed"
	ResultMuted    = "muted"
	ResultFiltered = "filtered"
)

// HistoryEntry is one dispatched notification as shown on the Web UI history page.
type HistoryEntry struct {
	Time     time.Time `json:"time"`
	EventID  string    `json:"event_id,omitempty"`
	ReviewID string    `json:"review_id,omitempty"`
	Camera   string    `json:"camera"`
	Labels   []string  `json:"labels,omitempty"`
	// Zones the event was associated with (current + entered), recorded
	// since v0.4.0 so feedback snapshots and the noise report can group
	// by zone; older lines lack it and load unchanged.
	Zones         []string `json:"zones,omitempty"`
	GenAITitle    string   `json:"genai_title,omitempty"`
	GenAISummary  string   `json:"genai_summary,omitempty"`
	GenAIThreat   string   `json:"genai_threat,omitempty"`
	Description   string   `json:"description,omitempty"`
	Providers     []string `json:"providers,omitempty"`
	IsGenAIUpdate bool     `json:"is_genai_update,omitempty"`
	// Backfill marks an entry recovered after an MQTT outage.
	Backfill bool `json:"backfill,omitempty"`
	IsTest   bool `json:"is_test,omitempty"`
	// Held marks the "waiting for GenAI" entry recorded when a
	// send_after_genai profile holds its notification. It is a state
	// note, not a dispatch: the stats counters skip it, and the eventual
	// release/timeout entry records the actual send.
	Held bool `json:"held,omitempty"`
	OK   bool `json:"ok"`
	// Result is the console filter category (sent/failed/muted/filtered).
	// Entries recorded before v0.2.0 lack it; ResultOf derives it then.
	Result string `json:"result,omitempty"`
	// Detail is the legacy human text (Chinese), kept for exports and
	// older clients. DetailCode/DetailArgs are the structured form the
	// console renders in the UI language; TitleCode/TitleArgs do the
	// same for backend-generated titles (GenAITitle stays the sent /
	// legacy text). All additive: older lines lack them and the console
	// maps the known legacy Chinese strings for display instead.
	Detail     string            `json:"detail,omitempty"`
	DetailCode string            `json:"detail_code,omitempty"`
	DetailArgs map[string]string `json:"detail_args,omitempty"`
	TitleCode  string            `json:"title_code,omitempty"`
	TitleArgs  map[string]string `json:"title_args,omitempty"`

	// Ledger fields (v0.3.0 WS-A), all additive: pre-ledger lines lack
	// them and load unchanged, with kind/decision derived on read.
	ID         string            `json:"id,omitempty"`
	Kind       string            `json:"kind,omitempty"`
	Decision   string            `json:"decision,omitempty"`
	ReasonCode string            `json:"reason_code,omitempty"`
	ReasonArgs map[string]string `json:"reason_args,omitempty"`
	Gates      []GateOutcome     `json:"gates,omitempty"`
	Deliveries []Delivery        `json:"deliveries,omitempty"`
	Routing    *RoutingExplain   `json:"routing,omitempty"`
	// Ack state, written by the action layer (WS-B) onto the original
	// entry; reserved here so the shape is stable.
	Acked    bool       `json:"acked,omitempty"`
	AckedAt  *time.Time `json:"acked_at,omitempty"`
	AckedVia string     `json:"acked_via,omitempty"`
	// Feedback verdict (v0.4.0 WS-B): useful|false_alarm, empty =
	// unmarked. Written back by the feedback layer like the ack state;
	// independent of it (ack = handled, feedback = quality judgement).
	Feedback    string     `json:"feedback,omitempty"`
	FeedbackAt  *time.Time `json:"feedback_at,omitempty"`
	FeedbackVia string     `json:"feedback_via,omitempty"`
	// Coalesced counts repeat suppressions of the same review for the
	// same reason folded into this entry (the entry itself is the first).
	Coalesced int `json:"coalesced,omitempty"`
	// ParentID links held/escalation/GenAI-update entries to the entry
	// they follow from.
	ParentID string `json:"parent_id,omitempty"`
	// Signals are classification/face/lpr results written back onto
	// this entry when Frigate recognises the tracked object after the
	// alert (v0.4.0 WS-D4). Older lines lack it and load unchanged.
	Signals []SignalNote `json:"signals,omitempty"`
}

// SignalNote is one recognised-signal result attached to a ledger
// entry: Type is classification|face|lpr, Value the sublabel / face
// name / plate, Model the classification model when known.
type SignalNote struct {
	Type  string    `json:"type"`
	Model string    `json:"model,omitempty"`
	Value string    `json:"value"`
	Score float64   `json:"score,omitempty"`
	At    time.Time `json:"at"`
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
	// A coalesced suppression appends an updated line carrying the same
	// entry id; keep only the last occurrence of each id.
	seenID := map[string]bool{}
	deduped := make([]HistoryEntry, 0, len(entries))
	for i := len(entries) - 1; i >= 0; i-- {
		if entries[i].ID != "" {
			if seenID[entries[i].ID] {
				continue
			}
			seenID[entries[i].ID] = true
		}
		deduped = append(deduped, entries[i])
	}
	entries = deduped
	for i, j := 0, len(entries)-1; i < j; i, j = i+1, j-1 {
		entries[i], entries[j] = entries[j], entries[i]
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
// It returns the entry id. A suppressed entry whose review (or event) and
// reason match an earlier retained suppression — with no sent/held entry
// for the same review in between — coalesces into that entry instead:
// its count grows, its time refreshes, and an updated line with the same
// id is appended (the loader keeps the last line per id). Review updates
// re-fire the same filter many times; without this the ledger would be
// mostly repeats of one drop.
func prependHistory(entry HistoryEntry) string {
	historyMu.Lock()
	defer historyMu.Unlock()
	if entry.Time.IsZero() {
		entry.Time = time.Now()
	}
	if entry.ID == "" {
		entry.ID = newLedgerID(entry.Time)
	}
	if entry.Result == "" {
		entry.Result = ResultOf(entry)
	}
	stampFeedbackOnEntry(&entry)
	// Silence recap accumulation: counts held events per mute/quiet
	// scope. Runs under historyMu; the accumulator only touches its
	// own state file and never calls back into history.
	if DecisionOf(entry) == DecisionSuppressed {
		noteRecapBlocked(entry)
	}
	if DecisionOf(entry) == DecisionSuppressed && entry.ReasonCode != "" {
		key := entry.ReviewID
		if key == "" {
			key = entry.EventID
		}
		if key != "" {
			for i, e := range historyEntries {
				eKey := e.ReviewID
				if eKey == "" {
					eKey = e.EventID
				}
				if eKey != key {
					continue
				}
				if DecisionOf(e) == DecisionSuppressed && e.ReasonCode == entry.ReasonCode && e.Camera == entry.Camera {
					e.Coalesced++
					e.Time = entry.Time
					if len(entry.Gates) > 0 {
						e.Gates = entry.Gates
					}
					if entry.ReasonArgs != nil {
						e.ReasonArgs = entry.ReasonArgs
					}
					// Move to front in place: allocating a fresh
					// retention-sized slice per entry (544 B x retention)
					// made ledger writes GC-bound under event storms.
					copy(historyEntries[1:i+1], historyEntries[:i])
					historyEntries[0] = e
					appendHistoryLocked(e)
					recordStats(entry)
					recordMetrics(entry)
					return e.ID
				}
				break // a different decision for this review ends the run
			}
		}
	}
	// Prepend in place (see the coalesce path): shift the retained
	// window right by one instead of allocating a new slice per entry.
	if len(historyEntries) > historyRetention {
		historyEntries = historyEntries[:historyRetention]
	}
	if len(historyEntries) < historyRetention {
		historyEntries = append(historyEntries, HistoryEntry{})
	}
	copy(historyEntries[1:], historyEntries[:len(historyEntries)-1])
	historyEntries[0] = entry
	appendHistoryLocked(entry)
	recordStats(entry)
	recordMetrics(entry)
	return entry.ID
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

// RecordHistory records one dispatched alert whose per-channel results
// are not known to the caller (legacy callers and tests); the send path
// records through recordDispatch with real deliveries.
func RecordHistory(event models.Event, providers []string, isGenAIUpdate bool, isTest bool) string {
	detail := strings.Join(providers, ", ")
	if isGenAIUpdate {
		detail += " · GenAI update"
	}
	if isTest {
		detail += " · test"
	}
	entry := baseEntry(event)
	entry.Providers = providers
	entry.IsGenAIUpdate = isGenAIUpdate
	entry.IsTest = isTest
	entry.OK = len(providers) > 0
	entry.Kind = KindAlert
	if isGenAIUpdate {
		entry.Kind = KindGenAIUpdate
	}
	if isTest {
		entry.Kind = KindTest
	}
	if entry.OK {
		entry.Decision = DecisionSent
	} else {
		entry.Decision = DecisionFailed
		entry.ReasonCode = ReasonNoEligibleProvider
	}
	entry.Result = resultForDecision(entry.Decision, entry.ReasonCode)
	entry.Detail = detail
	switch {
	case isTest:
		entry.DetailCode = "test"
	case isGenAIUpdate:
		entry.DetailCode = "genai_update"
	default:
		entry.DetailCode = "providers"
	}
	entry.DetailArgs = map[string]string{"providers": strings.Join(providers, ", ")}
	return prependHistory(entry)
}

// recordDispatch records a dispatch after delivery finished, with the
// gate chain, routing explanation and per-profile results attached.
func recordDispatch(entry HistoryEntry, deliveries []Delivery) string {
	stampAckOnEntry(&entry)
	entry.Deliveries = deliveries
	var providers []string
	seen := map[string]bool{}
	for _, d := range deliveries {
		if d.Status == DeliverySkipped || seen[d.Provider] {
			continue
		}
		seen[d.Provider] = true
		providers = append(providers, d.Provider)
	}
	entry.Providers = providers
	entry.Decision = decisionForDeliveries(deliveries)
	entry.OK = entry.Decision == DecisionSent || entry.Decision == DecisionPartial
	if entry.Decision == DecisionPartial || entry.Decision == DecisionFailed {
		entry.ReasonCode = ReasonProviderFailed
	}
	entry.Result = resultForDecision(entry.Decision, entry.ReasonCode)
	if entry.Detail == "" {
		entry.Detail = strings.Join(providers, ", ")
	}
	if entry.DetailCode == "" {
		entry.DetailCode = "providers"
		entry.DetailArgs = map[string]string{"providers": strings.Join(providers, ", ")}
	}
	return prependHistory(entry)
}

// recordSuppressedEntry records a gate drop inside the send path, with
// the gate chain accumulated up to the dropping gate.
func recordSuppressedEntry(entry HistoryEntry, reason string, args map[string]string, detail string) string {
	entry.Decision = DecisionSuppressed
	entry.ReasonCode = reason
	entry.ReasonArgs = args
	entry.OK = false
	entry.Result = resultForDecision(DecisionSuppressed, reason)
	entry.Detail = detail
	if entry.DetailCode == "" {
		entry.DetailCode = "reason"
		entry.DetailArgs = mergeArgs(args, map[string]string{"reason_code": reason})
	}
	return prependHistory(entry)
}

// RecordHeldHistory records one phase of a send_after_genai hold:
// "held" when the notification starts waiting for GenAI (state note,
// Held=true, providers are the waiting profiles), "released" when the
// GenAI metadata arrived and the single enriched notification went out,
// "timeout" when the wait bound expired and it went out without GenAI
// content, and "dropped" when a switch/mute re-check at send time
// suppressed it. The dispatch path uses the richer recordHeldDispatch /
// recordHeldDrop; this form stays for callers without delivery results.
func RecordHeldHistory(event models.Event, providers []string, phase string) string {
	entry := heldEntry(event, providers, phase)
	return prependHistory(entry)
}

func heldEntry(event models.Event, providers []string, phase string) HistoryEntry {
	detail := strings.Join(providers, ", ")
	if detail != "" {
		detail += " · "
	}
	entry := baseEntry(event)
	entry.Providers = providers
	entry.IsGenAIUpdate = phase == "released"
	entry.OK = len(providers) > 0
	entry.Kind = KindHeld
	entry.Decision = DecisionSent
	entry.DetailArgs = map[string]string{"providers": strings.Join(providers, ", ")}
	switch phase {
	case "held":
		entry.Held = true
		entry.Decision = DecisionHeld
		entry.Detail = detail + "等待 GenAI 生成后发送"
		entry.DetailCode = "genai_held"
	case "released":
		entry.Detail = detail + "GenAI 生成后发送"
		entry.DetailCode = "genai_released"
	case "timeout":
		entry.Detail = detail + "GenAI 等待超时，已直接发送"
		entry.DetailCode = "genai_timeout"
	case "dropped":
		entry.OK = false
		entry.Decision = DecisionSuppressed
		entry.ReasonCode = ReasonChannelSwitchOff
		entry.Detail = detail + "GenAI 等待后未发送（开关/静默/渠道已关闭）"
		entry.DetailCode = "genai_dropped"
	}
	entry.Result = resultForDecision(entry.Decision, entry.ReasonCode)
	return entry
}

// RecordMutedDrop records an alert dropped by a timed mute.
func RecordMutedDrop(event models.Event, until time.Time) string {
	return RecordMutedDropReason(event, until, ReasonMutedCamera)
}

// RecordMutedDropReason is RecordMutedDrop with the mute layer named.
func RecordMutedDropReason(event models.Event, until time.Time, reason string) string {
	entry := baseEntry(event)
	entry.Kind = KindAlert
	if entry.IsGenAIUpdate {
		entry.Kind = KindGenAIUpdate
	}
	return recordSuppressedEntry(entry, reason,
		map[string]string{"muted_until": until.Format(time.RFC3339)},
		"已静默至 "+until.Format("15:04"))
}

// RecordSwitchOffDrop records an alert dropped by a control switch.
func RecordSwitchOffDrop(event models.Event, detail string) string {
	return RecordSwitchOffDropReason(event, detail, ReasonGlobalSwitchOff)
}

// RecordSwitchOffDropReason is RecordSwitchOffDrop with the switch named.
func RecordSwitchOffDropReason(event models.Event, detail string, reason string) string {
	entry := baseEntry(event)
	entry.Kind = KindAlert
	if entry.IsGenAIUpdate {
		entry.Kind = KindGenAIUpdate
	}
	return recordSuppressedEntry(entry, reason, nil, detail)
}

// RecordCapDrop records an alert dropped by the hourly cap.
func RecordCapDrop(event models.Event) string {
	entry := baseEntry(event)
	entry.Kind = KindAlert
	if entry.IsGenAIUpdate {
		entry.Kind = KindGenAIUpdate
	}
	return recordSuppressedEntry(entry, ReasonHourlyCap, nil, "已达每小时上限")
}

// RecordEscalationHistory records a GenAI escalation dispatch without
// per-channel results (legacy callers); the send path records through
// recordDispatch.
func RecordEscalationHistory(event models.Event, providers []string) string {
	detail := strings.Join(providers, ", ")
	if detail != "" {
		detail += " · "
	}
	detail += "GenAI 升级提醒"
	entry := baseEntry(event)
	entry.Providers = providers
	entry.IsGenAIUpdate = false
	entry.OK = len(providers) > 0
	entry.Kind = KindEscalation
	if entry.OK {
		entry.Decision = DecisionSent
	} else {
		entry.Decision = DecisionSuppressed
		entry.ReasonCode = ReasonHourlyCap
	}
	entry.Result = resultForDecision(entry.Decision, entry.ReasonCode)
	entry.Detail = detail
	entry.DetailCode = "genai_escalation"
	entry.DetailArgs = map[string]string{"providers": strings.Join(providers, ", ")}
	return prependHistory(entry)
}

// RecordScheduledSummary records a GenAI summary outcome without
// per-channel results; dispatchSummary records through recordDispatch
// when it actually sends.
func RecordScheduledSummary(event models.Event, providers []string, label string) string {
	return recordSummaryEntry(event, providers, label, "", nil)
}

func recordSummaryEntry(event models.Event, providers []string, label, reason string, args map[string]string) string {
	return recordSummaryEntryCoded(event, providers, label, reason, args, "", nil, "", nil)
}

// recordSummaryEntryCoded additionally records the structured label
// (detail_code "summary" + label_code/window/frequency/digest_source
// args) and title code so the console renders both in the UI language.
func recordSummaryEntryCoded(event models.Event, providers []string, label, reason string, args map[string]string, labelCode string, labelArgs map[string]string, titleCode string, titleArgs map[string]string) string {
	detail := strings.Join(providers, ", ")
	if detail != "" {
		detail += " · "
	}
	detail += label
	entry := baseEntry(event)
	entry.Camera = "全部相机"
	entry.Providers = providers
	entry.OK = len(providers) > 0
	entry.Kind = KindSummary
	if entry.OK {
		entry.Decision = DecisionSent
	} else {
		entry.Decision = DecisionSuppressed
		entry.ReasonCode = reason
		if entry.ReasonCode == "" {
			entry.ReasonCode = ReasonNoEligibleProvider
		}
	}
	entry.ReasonArgs = args
	entry.Result = resultForDecision(entry.Decision, entry.ReasonCode)
	entry.Detail = detail
	if labelCode != "" {
		entry.DetailCode = "summary"
		entry.DetailArgs = mergeArgs(labelArgs, map[string]string{
			"providers":  strings.Join(providers, ", "),
			"label_code": labelCode,
		})
		if src := args["digest_source"]; src != "" {
			entry.DetailArgs["digest_source"] = src
		}
		if reason != "" {
			entry.DetailArgs["drop_reason"] = reason
		}
		if until := args["muted_until"]; until != "" {
			entry.DetailArgs["muted_until"] = until
		}
	}
	entry.TitleCode = titleCode
	entry.TitleArgs = titleArgs
	return prependHistory(entry)
}

// RecordSystemAlert records a disconnect/recovery system alert outcome
// without per-channel results.
func RecordSystemAlert(event models.Event, providers []string, label string) string {
	return recordSystemEntry(event, providers, label, "")
}

func recordSystemEntry(event models.Event, providers []string, label, reason string) string {
	return recordSystemEntryCoded(event, providers, label, reason, "", nil, "", nil)
}

func recordSystemEntryCoded(event models.Event, providers []string, label, reason string, labelCode string, labelArgs map[string]string, titleCode string, titleArgs map[string]string) string {
	detail := strings.Join(providers, ", ")
	if detail != "" {
		detail += " · "
	}
	detail += label
	entry := baseEntry(event)
	if entry.Camera == "" {
		entry.Camera = "全部相机"
	}
	entry.Providers = providers
	entry.OK = len(providers) > 0
	entry.Kind = KindSystem
	if entry.OK {
		entry.Decision = DecisionSent
	} else {
		entry.Decision = DecisionSuppressed
		entry.ReasonCode = reason
		if entry.ReasonCode == "" {
			entry.ReasonCode = ReasonNoEligibleProvider
		}
	}
	entry.Result = resultForDecision(entry.Decision, entry.ReasonCode)
	entry.Detail = detail
	if labelCode != "" {
		entry.DetailCode = "system"
		entry.DetailArgs = mergeArgs(labelArgs, map[string]string{
			"providers":  strings.Join(providers, ", "),
			"label_code": labelCode,
		})
		if reason != "" {
			entry.DetailArgs["drop_reason"] = reason
		}
	}
	entry.TitleCode = titleCode
	entry.TitleArgs = titleArgs
	return prependHistory(entry)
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
	case strings.Contains(d, "已静默") || strings.Contains(d, "已静音") || strings.Contains(d, "冷却") ||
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
	Camera   string
	Result   string
	Channel  string
	Search   string
	Reason   string
	Kind     string
	Decision string
	From     time.Time
	To       time.Time
	Limit    int
	Offset   int
}

// HistoryPage is one filtered page plus the facet values the console filter
// dropdowns need (all cameras/channels present in retained history).
type HistoryPage struct {
	Entries   []HistoryEntry
	Total     int
	Cameras   []string
	Providers []string
	Reasons   []string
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
			for _, d := range e.Deliveries {
				if d.Provider == q.Channel && d.Status != DeliverySkipped {
					found = true
					break
				}
			}
		}
		if !found {
			return false
		}
	}
	if q.Reason != "" && e.ReasonCode != q.Reason {
		return false
	}
	if q.Kind != "" && KindOf(e) != q.Kind {
		return false
	}
	if q.Decision != "" && DecisionOf(e) != q.Decision {
		return false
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
			e.ReasonCode, KindOf(e), DecisionOf(e),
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
	reasonSeen := map[string]bool{}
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
		if e.ReasonCode != "" && !reasonSeen[e.ReasonCode] {
			reasonSeen[e.ReasonCode] = true
			page.Reasons = append(page.Reasons, e.ReasonCode)
		}
		if q.matches(e) {
			e.Result = ResultOf(e)
			matched = append(matched, e)
		}
	}
	sort.Strings(page.Cameras)
	sort.Strings(page.Providers)
	sort.Strings(page.Reasons)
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
	if page.Reasons == nil {
		page.Reasons = []string{}
	}
	return page
}

// cameraLabelLang renders the stored all-cameras sentinel in lang;
// real camera names are user data and pass through.
// topCountsLang is topCounts with the all-cameras sentinel rendered
// in lang (stored camera names pass through).
func topCountsLang(m map[string]int, n int, lang string) []string {
	out := topCounts(m, n)
	for i, c := range out {
		if strings.HasPrefix(c, "全部相机 ") {
			out[i] = cameraLabelLang("全部相机", lang) + strings.TrimPrefix(c, "全部相机")
		}
	}
	return out
}

func cameraLabelLang(camera, lang string) string {
	if camera == "全部相机" {
		return pick(lang, "全部相机", "All cameras")
	}
	return camera
}

// detailTextLang renders an entry's detail in lang from its structured
// code when present (used by the statistics digest's recent-failure
// lines); legacy entries fall back to the stored text.
func detailTextLang(e HistoryEntry, lang string) string {
	switch e.DetailCode {
	case "reason":
		return reasonLabelLang(e.DetailArgs["reason_code"], lang)
	case "genai_held":
		return pick(lang, "等待 GenAI 生成后发送", "Held for GenAI, then sent")
	case "genai_released":
		return pick(lang, "GenAI 生成后发送", "Sent after GenAI")
	case "genai_timeout":
		return pick(lang, "GenAI 等待超时，已直接发送", "GenAI wait timed out; sent as-is")
	case "genai_dropped":
		return pick(lang, "GenAI 等待后未发送", "Not sent after GenAI wait")
	case "genai_escalation":
		return pick(lang, "GenAI 升级提醒", "GenAI escalation")
	case "genai_update":
		return pick(lang, "GenAI 更新", "GenAI update")
	case "test":
		return pick(lang, "测试通知", "Test notification")
	case "ack_cancelled":
		return pick(lang, "已确认，等待中的通知已取消", "Acknowledged; held notification cancelled")
	default:
		if e.Detail != "" {
			return e.Detail
		}
		return strings.Join(e.Providers, ", ")
	}
}
