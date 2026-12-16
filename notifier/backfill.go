package notifier

import (
	"fmt"
	"strings"
	"sync"
	"time"

	"github.com/rs/zerolog/log"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
)

// MQTT review backfill status + ledger recording (opt-in,
// alerts.general.mqtt_backfill.enabled, default off). The fetch and
// replay live in the events package; this file owns the console
// snapshot, the one-line result entry and the overflow summary so
// "did the outage lose anything" always has a recorded answer:
// recovered / skipped-already-known / expired counts, never a guess.

// BackfillStatus is the console snapshot of the last backfill run
// (the wire type lives in models so /status carries it directly).
type BackfillStatus = models.MQTTBackfillStatus

var (
	backfillMu     sync.Mutex
	backfillStatus BackfillStatus
)

// SetBackfillStatus publishes the latest run outcome for the API.
func SetBackfillStatus(st BackfillStatus) {
	backfillMu.Lock()
	backfillStatus = st
	backfillMu.Unlock()
	st.Effective, st.EffectiveReason = backfillEffective(
		config.ConfigData.Alerts.General.MQTTBackfillOn())
	config.Internal.Status.MQTTBackfill = st
}

// GetBackfillStatus returns the snapshot; Enabled and Effective
// always reflect the saved config so the console never claims a
// stale toggle state — or a toggle that cannot run because the app
// is not in reviews mode / Frigate MQTT is off.
func GetBackfillStatus() BackfillStatus {
	backfillMu.Lock()
	st := backfillStatus
	backfillMu.Unlock()
	st.Enabled = config.ConfigData.Alerts.General.MQTTBackfillOn()
	st.Effective, st.EffectiveReason = backfillEffective(st.Enabled)
	return st
}

// backfillEffective mirrors the events-layer run condition (toggle
// on + Frigate MQTT enabled + reviews mode) for the status snapshot.
func backfillEffective(enabled bool) (bool, string) {
	if !enabled {
		return false, ""
	}
	if !strings.EqualFold(config.ConfigData.App.Mode, "reviews") {
		return false, "mode_not_reviews"
	}
	if !config.ConfigData.Frigate.MQTT.Enabled {
		return false, "mqtt_disabled"
	}
	return true, ""
}

// RecordBackfillFailure writes a failed attempt into the status
// snapshot without touching the last successful counts, so the
// console shows "the last try failed, retrying on reconnect"
// instead of presenting the previous result as fresh. category is
// a stable machine string, never raw error text.
func RecordBackfillFailure(category string, at time.Time, downMinutes int) {
	backfillMu.Lock()
	st := backfillStatus
	st.Enabled = true
	st.LastError = category
	st.LastErrorAt = at
	if st.LastCheckAt.IsZero() {
		st.DownMinutes = downMinutes
	}
	backfillStatus = st
	backfillMu.Unlock()
	st.Effective, st.EffectiveReason = backfillEffective(true)
	config.Internal.Status.MQTTBackfill = st
}

// ReviewKnown reports whether the ledger already holds any entry for
// this review (sent, suppressed or held). Backfill dedupe keys off
// the ledger, not the in-memory notified cache, so a restart during
// the outage cannot re-ring an alert that already went out.
func ReviewKnown(reviewID string) bool {
	if reviewID == "" {
		return false
	}
	historyMu.Lock()
	defer historyMu.Unlock()
	for _, e := range historyEntries {
		if e.ReviewID == reviewID {
			return true
		}
	}
	return false
}

// backfillResultText renders the one result sentence in lang,
// including the truncation honesty clause when the fetch hit the
// pull cap: the counts then cover only the newest reviews pulled.
func backfillResultText(lang string, st BackfillStatus) string {
	if normLang(lang) == "en" {
		s := fmt.Sprintf("MQTT was down about %d min: %d review(s) recovered, %d already known skipped, %d too old to recover",
			st.DownMinutes, st.Recovered, st.Skipped, st.Expired)
		if st.Overflow > 0 {
			s += fmt.Sprintf(", %d more folded into one summary", st.Overflow)
		}
		s += "."
		if st.FetchTruncated {
			s += fmt.Sprintf(" Only the newest %d reviews were pulled back; older ones in the gap may be missing from these counts.", st.FetchLimit)
		}
		return s
	}
	s := fmt.Sprintf("MQTT 断联约 %d 分钟：补回处理 %d 条、跳过已发/已记 %d 条、过期未补 %d 条",
		st.DownMinutes, st.Recovered, st.Skipped, st.Expired)
	if st.Overflow > 0 {
		s += fmt.Sprintf("，另有 %d 条超量合并为一条汇总", st.Overflow)
	}
	s += "。"
	if st.FetchTruncated {
		s += fmt.Sprintf("这次只拉回最近 %d 条，断联期间更早的活动可能没算进来。", st.FetchLimit)
	}
	return s
}

// RecordBackfillResult writes the result sentence to the ledger. An
// empty run (nothing recovered, skipped or expired) records nothing:
// a reconnect blip with no gap must not spam the ledger.
func RecordBackfillResult(st BackfillStatus) {
	SetBackfillStatus(st)
	if st.Recovered+st.Skipped+st.Expired+st.Overflow == 0 {
		return
	}
	lang := notifyLang()
	body := backfillResultText(lang, st)
	args := map[string]string{
		"down_minutes": fmt.Sprintf("%d", st.DownMinutes),
		"recovered":    fmt.Sprintf("%d", st.Recovered),
		"skipped":      fmt.Sprintf("%d", st.Skipped),
		"expired":      fmt.Sprintf("%d", st.Expired),
		"overflow":     fmt.Sprintf("%d", st.Overflow),
	}
	if st.FetchTruncated {
		args["fetch_truncated"] = "true"
		args["fetch_limit"] = fmt.Sprintf("%d", st.FetchLimit)
	}
	event := summaryEvent(body, time.Now())
	event.Extra.GenAITitle = pick(lang, "断联回补结果", "MQTT backfill result")
	entry := baseEntry(event)
	entry.Camera = "全部相机"
	entry.Kind = KindSystem
	entry.Decision = DecisionSent
	entry.OK = true
	entry.Result = ResultSent
	entry.Detail = body
	entry.DetailCode = "mqtt_backfill"
	entry.DetailArgs = args
	entry.TitleCode = "mqtt_backfill_title"
	entry.TitleArgs = args
	entry.Backfill = true
	prependHistory(entry)
	log.Info().Int("recovered", st.Recovered).Int("skipped", st.Skipped).
		Int("expired", st.Expired).Int("overflow", st.Overflow).
		Msg("MQTT backfill finished")
}

// RecordBackfillOverflowReviews writes one suppressed ledger entry
// per overflow review (camera, labels, zones, review start time),
// so the overflow summary's "open the ledger to see them one by
// one" is literally true and the watermark passing them leaves a
// trace. Returns how many reviews now have a ledger entry; the
// caller reports that number, so summary and ledger always agree.
func RecordBackfillOverflowReviews(reviews []models.Review) int {
	lang := notifyLang()
	recorded := 0
	for _, review := range reviews {
		started := time.Unix(int64(review.StartTime), 0)
		labels := review.Data.Objects
		if len(labels) == 0 {
			labels = review.Data.Audio
		}
		var body string
		if normLang(lang) == "en" {
			body = fmt.Sprintf("During the MQTT outage: %s on %s at %s — past the per-run replay cap, folded into the overflow summary instead of ringing on its own.",
				strings.Join(labels, ", "), review.Camera, started.Format("15:04"))
		} else {
			body = fmt.Sprintf("MQTT 断联期间：%s 在 %s（%s），超过单次回补上限，合并进超量汇总，没有单独响。",
				strings.Join(labels, ", "), review.Camera, started.Format("15:04"))
		}
		event := summaryEvent(body, started)
		event.Camera = review.Camera
		event.Extra.ReviewID = review.ID
		event.Extra.Backfill = true
		if len(labels) > 0 {
			event.Label = labels[0]
		}
		entry := baseEntry(event)
		entry.Time = started
		entry.GenAITitle = ""
		entry.GenAISummary = ""
		entry.Labels = labels
		entry.Zones = review.Data.Zones
		entry.Kind = KindAlert
		entry.Decision = DecisionSuppressed
		entry.ReasonCode = ReasonBackfillOverflow
		entry.ReasonArgs = map[string]string{
			"camera":     review.Camera,
			"labels":     strings.Join(labels, ","),
			"started_at": started.Format(time.RFC3339),
		}
		entry.Gates = []GateOutcome{{Gate: "backfill", Outcome: GateDrop, Detail: ReasonBackfillOverflow}}
		entry.OK = false
		entry.Result = resultForDecision(DecisionSuppressed, ReasonBackfillOverflow)
		entry.Detail = body
		entry.DetailCode = "backfill_overflow_entry"
		entry.DetailArgs = entry.ReasonArgs
		entry.Backfill = true
		prependHistory(entry)
		if ReviewKnown(review.ID) {
			recorded++
		}
	}
	return recorded
}

// SendBackfillOverflowSummary sends ONE summary for the reviews past
// the per-run replay cap, instead of ringing once per review after a
// long outage. It respects the unified silence gate (global switch,
// all-camera mute, quiet hours) and the hourly cap; every outcome
// is recorded, and the per-review ledger entries already written
// keep the count visible when the summary is held back.
func SendBackfillOverflowSummary(n int, cameras []string) {
	if n <= 0 {
		return
	}
	lang := notifyLang()
	title := pick(lang, "断联期间还有活动", "More activity during the outage")
	var body string
	if normLang(lang) == "en" {
		body = fmt.Sprintf("%d more review(s) happened while MQTT was down and were not replayed one by one. Open the console ledger to see them.", n)
	} else {
		body = fmt.Sprintf("MQTT 断联期间还有 %d 条活动，没有逐条补发。打开控制台账本可以逐条看。", n)
	}
	if len(cameras) > 0 {
		body += pick(lang, " 相机：", " Cameras: ") + strings.Join(cameras, ", ") + pick(lang, "。", ".")
	}
	event := summaryEvent(body, time.Now())
	event.Extra.GenAITitle = title
	args := map[string]string{"count": fmt.Sprintf("%d", n), "cameras": strings.Join(cameras, ",")}
	record := func(providers []string, reason string, gateArgs map[string]string, deliveries []Delivery) {
		entry := baseEntry(event)
		entry.Camera = "全部相机"
		entry.Kind = KindSystem
		entry.Detail = title + " · " + body
		entry.DetailCode = "mqtt_backfill_overflow"
		entry.DetailArgs = mergeArgs(mergeArgs(args, gateArgs),
			map[string]string{"providers": strings.Join(providers, ", ")})
		entry.TitleCode = "mqtt_backfill_overflow_title"
		entry.TitleArgs = args
		entry.Backfill = true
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
	if drop := summarySilenceGate(nil, time.Now()); drop != nil {
		record(nil, drop.reason, drop.args, nil)
		return
	}
	senders := allAlertSenders()
	if len(senders) == 0 {
		record(nil, ReasonNoEligibleProvider, nil, nil)
		return
	}
	if !hourlyCap.allow(config.ConfigData.Alerts.General.MaxNotificationsPerHour) {
		record(nil, ReasonHourlyCap, nil, nil)
		return
	}
	config.Internal.Status.LastNotification = time.Now()
	results := deliverWithFallback(senders, event, nil, true)
	record(senderNames(senders), "", nil, results)
}
