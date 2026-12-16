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

// Silence-end recap (opt-in, alerts.general.silence_recap.enabled,
// default off): while a timed mute (global or per-camera) or the
// global quiet hours hold alerts back, the held events accumulate
// here — count, highest threat, cameras/labels, window. When the
// silence ends (expiry, manual unmute, or quiet hours ending) ONE
// summary goes out, never one per held event, and nothing goes out
// when nothing was held. If another silence layer is still on when
// this one ends (or the hourly cap / no usable channel holds it),
// the bucket is kept and retried instead of swallowed: the hold is
// recorded in the ledger once per reason, and the summary rings
// when the last layer clears, so the count never vanishes.
//
// Accumulation runs even while the recap is off (counts only, no
// content), so turning it on mid-mute still recaps the whole
// silence; at the end, a disabled recap simply discards. State is
// persisted next to mute.json so a restart during a long mute does
// not lose the count.

type recapBucket struct {
	Scope string `json:"scope"` // global | camera:<name> | quiet
	Count int    `json:"count"`
	// UpdateCount counts GenAI updates swallowed by the same silence.
	// They are not new alerts, so they never join Count; the recap
	// sentence names them separately ("the original message stayed
	// unchanged"). Additive: old state files load with zero.
	UpdateCount int             `json:"update_count,omitempty"`
	MaxThreat   int             `json:"max_threat"`
	ThreatSeen  bool            `json:"threat_seen"`
	First       time.Time       `json:"first"`
	Last        time.Time       `json:"last"`
	Until       time.Time       `json:"until,omitempty"` // mute expiry, when known
	Cameras     map[string]bool `json:"cameras,omitempty"`
	Labels      map[string]bool `json:"labels,omitempty"`
	Seen        map[string]bool `json:"seen,omitempty"` // review/event ids counted
	// BlockedReason is the last hold reason already written to the
	// ledger while this bucket waits for another silence layer (or
	// the hourly cap / a usable channel) to clear, so the 15s retry
	// tick records the hold once per reason instead of spamming.
	// Additive: old state files load with it empty.
	BlockedReason string `json:"blocked_reason,omitempty"`
}

var (
	recapMu      sync.Mutex
	recapBuckets = map[string]*recapBucket{}
	recapStarted bool
)

const recapSeenCap = 1000

func recapFilePath() string {
	return filepath.Join(filepath.Dir(config.ConfigFile), "silence_recap.json")
}

// noteRecapBlocked accumulates one suppressed entry. Called from
// prependHistory (historyMu held), so it must never block on IO
// beyond the small state file, and never call back into history.
func noteRecapBlocked(entry HistoryEntry) {
	if entry.IsTest {
		return
	}
	var scope string
	switch entry.ReasonCode {
	case ReasonMutedGlobal:
		scope = "global"
	case ReasonMutedCamera:
		scope = "camera:" + entry.Camera
	case ReasonQuietGlobal:
		scope = "quiet"
	default:
		return
	}
	isUpdate := entry.IsGenAIUpdate || KindOf(entry) == KindGenAIUpdate
	switch KindOf(entry) {
	case KindAlert, KindTrigger, KindHeld, KindSignal, KindGenAIUpdate:
	default:
		return
	}
	key := entry.ReviewID
	if key == "" {
		key = entry.EventID
	}
	if isUpdate && key != "" {
		key = "u:" + key // an update and its alert count separately
	}
	now := entry.Time
	if now.IsZero() {
		now = time.Now()
	}
	recapMu.Lock()
	b := recapBuckets[scope]
	if b == nil {
		b = &recapBucket{Scope: scope, First: now,
			Cameras: map[string]bool{}, Labels: map[string]bool{}, Seen: map[string]bool{}}
		recapBuckets[scope] = b
	}
	if key != "" {
		if b.Seen[key] {
			recapMu.Unlock()
			return // same review re-suppressed: counted once
		}
		if len(b.Seen) < recapSeenCap {
			b.Seen[key] = true
		}
	}
	if isUpdate {
		b.UpdateCount++
	} else {
		b.Count++
	}
	b.Last = now
	if entry.Camera != "" {
		b.Cameras[entry.Camera] = true
	}
	for _, l := range entry.Labels {
		if l != "" {
			b.Labels[l] = true
		}
	}
	if entry.GenAIThreat != "" {
		b.ThreatSeen = true
		if lvl := threatLevel(models.Event{Extra: models.ExtraFields{GenAIThreatLevel: entry.GenAIThreat}}); lvl > b.MaxThreat {
			b.MaxThreat = lvl
		}
	}
	if raw := entry.ReasonArgs["muted_until"]; raw != "" {
		if until, err := time.Parse(time.RFC3339, raw); err == nil {
			b.Until = until
		}
	}
	saveRecapLocked()
	recapMu.Unlock()
}

func saveRecapLocked() {
	if config.ConfigFile == "" {
		return
	}
	data, err := json.Marshal(recapBuckets)
	if err != nil {
		return
	}
	// Atomic replace at 0600: the file holds the household's held
	// activity counts/cameras, and a crash mid-write must not leave
	// a torn bucket file behind.
	tmp := recapFilePath() + ".tmp"
	_ = os.Remove(tmp) // a stale tmp must not keep its old mode
	if os.WriteFile(tmp, data, 0o600) == nil {
		_ = os.Rename(tmp, recapFilePath())
	}
}

func loadRecap() {
	data, err := os.ReadFile(recapFilePath())
	if err != nil {
		return
	}
	var loaded map[string]*recapBucket
	if json.Unmarshal(data, &loaded) != nil {
		return
	}
	recapMu.Lock()
	for scope, b := range loaded {
		if b != nil && b.Count+b.UpdateCount > 0 {
			if b.Cameras == nil {
				b.Cameras = map[string]bool{}
			}
			if b.Labels == nil {
				b.Labels = map[string]bool{}
			}
			if b.Seen == nil {
				b.Seen = map[string]bool{}
			}
			recapBuckets[scope] = b
		}
	}
	recapMu.Unlock()
}

// StartSilenceRecapWatcher loads persisted buckets and ticks for
// silence endings that have no explicit unmute call: mute expiry
// and quiet-hours end. Manual unmutes flush immediately via
// flushRecapScope.
func StartSilenceRecapWatcher() {
	recapMu.Lock()
	if recapStarted {
		recapMu.Unlock()
		return
	}
	recapStarted = true
	recapMu.Unlock()
	loadRecap()
	go func() {
		ticker := time.NewTicker(15 * time.Second)
		defer ticker.Stop()
		for range ticker.C {
			recapTick(time.Now())
		}
	}()
}

// recapTick flushes buckets whose silence has ended.
func recapTick(now time.Time) {
	recapMu.Lock()
	var scopes []string
	for scope, b := range recapBuckets {
		if b.Count+b.UpdateCount == 0 {
			continue
		}
		switch {
		case scope == "global":
			if muted, _ := GlobalMuted(); !muted {
				scopes = append(scopes, scope)
			}
		case strings.HasPrefix(scope, "camera:"):
			if muted, _ := IsMuted(strings.TrimPrefix(scope, "camera:")); !muted {
				scopes = append(scopes, scope)
			}
		case scope == "quiet":
			if !quietHoursActive(now, config.ConfigData.Alerts.Quiet) {
				scopes = append(scopes, scope)
			}
		}
	}
	recapMu.Unlock()
	for _, scope := range scopes {
		flushRecapScope(scope)
	}
}

// quietHoursActive mirrors the events-layer quiet check for the
// global quiet window (empty start/end = never quiet).
func quietHoursActive(now time.Time, q models.Quiet) bool {
	if q.Start == "" || q.End == "" || q.Start == q.End {
		return false
	}
	cur := now.Format("15:04")
	if q.End < q.Start { // overnight
		return cur >= q.Start || cur < q.End
	}
	return cur >= q.Start && cur < q.End
}

// recapGateCameras names the camera scope a bucket's summary is
// tied to for the unified silence gate; all-camera scopes pass nil.
func recapGateCameras(scope string) []string {
	if strings.HasPrefix(scope, "camera:") {
		return []string{strings.TrimPrefix(scope, "camera:")}
	}
	return nil
}

// recapHold judges whether a recap may ring now: the unified
// silence gate (another silence layer still on — a camera recap
// must not break an all-camera mute or quiet hours, and vice versa),
// a usable channel, and the hourly cap (peeked, not reserved: the
// reservation happens in dispatchRecap). A hold is retryable: the
// bucket stays and the tick tries again, so held counts are never
// swallowed by a layer that ends later.
func recapHold(scope string, now time.Time) *summaryGateDrop {
	if drop := summarySilenceGate(recapGateCameras(scope), now); drop != nil {
		return drop
	}
	if len(allAlertSenders()) == 0 {
		return &summaryGateDrop{reason: ReasonNoEligibleProvider, suffix: "没有可用渠道"}
	}
	if !hourlyCap.peek(config.ConfigData.Alerts.General.MaxNotificationsPerHour) {
		return &summaryGateDrop{reason: ReasonHourlyCap, suffix: "已达每小时上限"}
	}
	return nil
}

func cloneRecapBucket(b *recapBucket) *recapBucket {
	cp := *b
	cp.Cameras = map[string]bool{}
	for k := range b.Cameras {
		cp.Cameras[k] = true
	}
	cp.Labels = map[string]bool{}
	for k := range b.Labels {
		cp.Labels[k] = true
	}
	cp.Seen = map[string]bool{}
	for k := range b.Seen {
		cp.Seen[k] = true
	}
	return &cp
}

// rebucketRecap puts a claimed bucket back after dispatch was held
// by a race (the hold appeared between the pre-check and the send),
// merging into any bucket that started accumulating meanwhile.
func rebucketRecap(b *recapBucket, reason string) {
	recapMu.Lock()
	defer recapMu.Unlock()
	cur := recapBuckets[b.Scope]
	if cur == nil {
		b.BlockedReason = reason
		recapBuckets[b.Scope] = b
		saveRecapLocked()
		return
	}
	cur.Count += b.Count
	cur.UpdateCount += b.UpdateCount
	if b.MaxThreat > cur.MaxThreat {
		cur.MaxThreat = b.MaxThreat
	}
	cur.ThreatSeen = cur.ThreatSeen || b.ThreatSeen
	if cur.First.IsZero() || b.First.Before(cur.First) {
		cur.First = b.First
	}
	if b.Last.After(cur.Last) {
		cur.Last = b.Last
	}
	for k := range b.Cameras {
		cur.Cameras[k] = true
	}
	for k := range b.Labels {
		cur.Labels[k] = true
	}
	for k := range b.Seen {
		if len(cur.Seen) < recapSeenCap {
			cur.Seen[k] = true
		}
	}
	cur.BlockedReason = reason
	saveRecapLocked()
}

// flushRecapScope sends one bucket's summary when the recap is
// enabled and no other silence layer holds it back. A held bucket
// stays put (counts keep accumulating) and the hold is recorded in
// the ledger once per reason; the tick retries until it can ring.
// Safe to call when no bucket exists.
func flushRecapScope(scope string) {
	recapMu.Lock()
	b := recapBuckets[scope]
	if b == nil || b.Count+b.UpdateCount == 0 {
		recapMu.Unlock()
		return
	}
	if !config.ConfigData.Alerts.General.SilenceRecapOn() {
		delete(recapBuckets, scope)
		saveRecapLocked()
		recapMu.Unlock()
		log.Debug().Str("scope", scope).Int("held", b.Count).
			Msg("Silence ended; recap disabled, held count discarded")
		return
	}
	snapshot := cloneRecapBucket(b)
	recapMu.Unlock()

	if hold := recapHold(scope, time.Now()); hold != nil {
		recapMu.Lock()
		cur := recapBuckets[scope]
		record := cur != nil && cur.BlockedReason != hold.reason
		if record {
			cur.BlockedReason = hold.reason
			saveRecapLocked()
		}
		recapMu.Unlock()
		if record {
			log.Info().Str("scope", scope).Int("held", snapshot.Count).
				Str("reason_code", hold.reason).
				Msg("Silence recap held back; bucket kept for retry")
			recordRecapEntry(snapshot, nil, hold.reason, hold.args, hold.suffix, nil)
		}
		return
	}

	recapMu.Lock()
	b = recapBuckets[scope]
	if b == nil || b.Count+b.UpdateCount == 0 {
		recapMu.Unlock()
		return
	}
	delete(recapBuckets, scope)
	saveRecapLocked()
	recapMu.Unlock()
	if reason := dispatchRecap(b); reason != "" {
		// A hold appeared between pre-check and dispatch; the
		// ledger already names it, and the count goes back to
		// the bucket instead of vanishing.
		rebucketRecap(b, reason)
	}
}

func recapScopeLabel(scope, lang string) string {
	switch {
	case scope == "global":
		return pick(lang, "全部静默", "all-camera mute")
	case scope == "quiet":
		return pick(lang, "静默时段", "quiet hours")
	case strings.HasPrefix(scope, "camera:"):
		return pick(lang, "相机 ", "camera ") + strings.TrimPrefix(scope, "camera:") + pick(lang, " 静默", " mute")
	}
	return scope
}

func threatWord(level int, seen bool, lang string) string {
	if !seen {
		return pick(lang, "未知（无 GenAI 判定）", "unknown (no GenAI verdict)")
	}
	switch level {
	case 2:
		return pick(lang, "严重", "Critical")
	case 1:
		return pick(lang, "可疑", "Suspicious")
	default:
		return pick(lang, "正常", "Normal")
	}
}

func sortedKeys(m map[string]bool) []string {
	out := make([]string, 0, len(m))
	for k := range m {
		out = append(out, k)
	}
	sort.Strings(out)
	return out
}

// recapText renders the one summary message in the notify language.
func recapText(b *recapBucket, lang string) (title, body string) {
	scope := recapScopeLabel(b.Scope, lang)
	title = pick(lang, "静默结束补报", "Silence recap")
	window := b.First.Format("01-02 15:04") + " – " + b.Last.Format("01-02 15:04")
	if lang == "en" {
		body = fmt.Sprintf("%d alert(s) were held during %s (%s). Highest threat: %s.",
			b.Count, scope, window, threatWord(b.MaxThreat, b.ThreatSeen, lang))
	} else {
		body = fmt.Sprintf("%s期间拦下 %d 条提醒（%s），最高威胁：%s。",
			scope, b.Count, window, threatWord(b.MaxThreat, b.ThreatSeen, lang))
	}
	if b.UpdateCount > 0 {
		if lang == "en" {
			body += fmt.Sprintf(" %d update(s) to already-sent alerts were also held back; those messages kept their old content.", b.UpdateCount)
		} else {
			body += fmt.Sprintf(" 另有 %d 条已发告警的更新被拦下，原消息保持不变。", b.UpdateCount)
		}
	}
	if cams := sortedKeys(b.Cameras); len(cams) > 0 {
		body += pick(lang, " 相机：", " Cameras: ") + strings.Join(cams, ", ") + pick(lang, "。", ".")
	}
	if labels := sortedKeys(b.Labels); len(labels) > 0 {
		body += pick(lang, " 对象：", " Labels: ") + strings.Join(labels, ", ") + pick(lang, "。", ".")
	}
	body += pick(lang, " 明细在控制台账本里。", " Details are in the console ledger.")
	return title, body
}

// recordRecapEntry writes one recap outcome to the ledger: sent
// (deliveries non-nil) or held back (reason + gate args, rendered
// by the console from drop_reason). Shared by the dispatch path and
// the held-bucket pre-check so both name the hold the same way.
func recordRecapEntry(b *recapBucket, providers []string, reason string, gateArgs map[string]string, suffix string, deliveries []Delivery) {
	lang := notifyLang()
	title, body := recapText(b, lang)
	event := summaryEvent(body, b.First)
	event.Extra.GenAITitle = title
	if strings.HasPrefix(b.Scope, "camera:") {
		event.Camera = strings.TrimPrefix(b.Scope, "camera:")
		event.Extra.CameraName = event.Camera
	}
	args := map[string]string{
		"scope": b.Scope, "count": fmt.Sprintf("%d", b.Count),
		"update_count": fmt.Sprintf("%d", b.UpdateCount),
		"max_threat":   fmt.Sprintf("%d", b.MaxThreat),
		"threat_seen":  fmt.Sprintf("%v", b.ThreatSeen),
		"first":        b.First.Format(time.RFC3339), "last": b.Last.Format(time.RFC3339),
		"cameras": strings.Join(sortedKeys(b.Cameras), ","),
		"labels":  strings.Join(sortedKeys(b.Labels), ","),
	}
	entry := baseEntry(event)
	if entry.Camera == "" {
		entry.Camera = "全部相机"
	}
	entry.Kind = KindSilenceRecap
	entry.Detail = title + " · " + body
	if suffix != "" {
		entry.Detail += " · " + suffix
	}
	entry.DetailCode = "silence_recap"
	entry.DetailArgs = mergeArgs(mergeArgs(args, gateArgs),
		map[string]string{"providers": strings.Join(providers, ", ")})
	entry.TitleCode = "silence_recap_title"
	entry.TitleArgs = args
	entry.ReasonArgs = mergeArgs(args, gateArgs)
	if deliveries != nil {
		entry.Gates = []GateOutcome{{Gate: "delivery", Outcome: deliveryGateOutcome(deliveries), Detail: deliveryDetail(deliveries)}}
		recordDispatch(entry, deliveries)
		return
	}
	entry.Decision = DecisionSuppressed
	entry.ReasonCode = reason
	entry.OK = false
	entry.Result = resultForDecision(DecisionSuppressed, reason)
	if reason != "" {
		entry.DetailArgs["drop_reason"] = reason
	}
	prependHistory(entry)
}

// dispatchRecap sends the summary through every enabled channel
// (per-provider filters and routing do not apply: it covers the
// whole silence), re-checking the unified silence gate, a usable
// channel and the hourly cap at send time. Every outcome is
// ledger-recorded; a hold returns its reason so the caller can put
// the count back in the bucket instead of losing it.
func dispatchRecap(b *recapBucket) string {
	lang := notifyLang()
	title, body := recapText(b, lang)
	event := summaryEvent(body, b.First)
	event.Extra.GenAITitle = title
	if strings.HasPrefix(b.Scope, "camera:") {
		event.Camera = strings.TrimPrefix(b.Scope, "camera:")
		event.Extra.CameraName = event.Camera
	}
	if hold := recapHold(b.Scope, time.Now()); hold != nil {
		recordRecapEntry(b, nil, hold.reason, hold.args, hold.suffix, nil)
		return hold.reason
	}
	if !hourlyCap.allow(config.ConfigData.Alerts.General.MaxNotificationsPerHour) {
		recordRecapEntry(b, nil, ReasonHourlyCap, nil, "已达每小时上限", nil)
		return ReasonHourlyCap
	}
	senders := allAlertSenders()
	config.Internal.Status.LastNotification = time.Now()
	results := deliverWithFallback(senders, event, nil, true)
	recordRecapEntry(b, senderNames(senders), "", nil, "", results)
	log.Info().Str("scope", b.Scope).Int("held", b.Count).Msg("Silence recap dispatched")
	return ""
}

// resetRecapForTest clears buckets (tests only).
func resetRecapForTest() {
	recapMu.Lock()
	recapBuckets = map[string]*recapBucket{}
	recapMu.Unlock()
}
