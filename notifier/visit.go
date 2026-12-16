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

// Visit merge (one alert per visit): the first alert for a camera+label
// goes out as usual; repeats arriving before the level's quiet window
// of silence has passed fold into the same visit instead of notifying
// again, and one summary ("still there for X minutes, Y times in
// total") follows once the visit goes quiet. This is flap damping for
// the parked-car / tree-shadow case: a visit that keeps retriggering
// produces two notifications at most, however long it lasts, while a
// genuinely new visit after a quiet gap notifies immediately.
//
// Levels replace seconds for the user (quiet 10m / balanced 5m /
// sensitive 2m of silence). The effective level comes from
// General.EffectiveVisitMerge, which keeps existing cooldown configs
// on their old semantics until a level is chosen explicitly.

type visitState struct {
	camera string
	label  string
	first  time.Time
	last   time.Time
	merged int // repeats folded in after the first alert
	window time.Duration
}

type visitTracker struct {
	mu     sync.Mutex
	visits map[string]*visitState
}

var visitMerge visitTracker

// check folds one alert into its visit. merged=true means suppress it
// (count is the running folded total). A first alert, or one after a
// full quiet window, passes and starts a new visit; an expired visit
// with folded repeats is returned for its summary via flushExpired
// semantics inline: the caller still sends the new alert, and the old
// summary is dispatched here first so ordering stays chronological.
func (t *visitTracker) check(camera, label string, settings models.General, now time.Time) (merged bool, level string, count int) {
	merged, level, count, _ = t.checkMode(camera, label, settings, now, true)
	return merged, level, count
}

// checkMode is check with the expired-summary side effect switchable:
// the replay preview runs the same tracker logic with dispatch=false
// and counts the summaries that would have been sent (summaryOwed)
// instead of sending them.
func (t *visitTracker) checkMode(camera, label string, settings models.General, now time.Time, dispatch bool) (merged bool, level string, count int, summaryOwed bool) {
	level = settings.EffectiveVisitMerge()
	window := time.Duration(models.VisitMergeWindowSeconds(level)) * time.Second
	if window <= 0 {
		return false, level, 0, false
	}
	key := camera + "\x00" + label
	t.mu.Lock()
	v := t.visits[key]
	if v != nil && now.Sub(v.last) < window {
		v.last = now
		v.merged++
		count = v.merged
		t.mu.Unlock()
		return true, level, count, false
	}
	var expired *visitState
	if v != nil && v.merged > 0 {
		expired = v
	}
	if t.visits == nil {
		t.visits = make(map[string]*visitState)
	}
	t.visits[key] = &visitState{camera: camera, label: label, first: now, last: now, window: window}
	t.mu.Unlock()
	if expired != nil {
		if dispatch {
			visitSummaryDispatch(expired)
		}
		return false, level, 0, true
	}
	return false, level, 0, false
}

// flushExpired dispatches summaries for visits that have gone quiet
// and drops their state. Called by the monitor ticker; also the seam
// tests drive with an explicit clock.
func (t *visitTracker) flushExpired(now time.Time) []*visitState {
	return t.flushExpiredMode(now, true)
}

// flushExpiredMode is flushExpired with dispatch switchable, for the
// replay preview (count summaries, never send).
func (t *visitTracker) flushExpiredMode(now time.Time, dispatch bool) []*visitState {
	t.mu.Lock()
	var done []*visitState
	for key, v := range t.visits {
		if now.Sub(v.last) >= v.window {
			if v.merged > 0 {
				done = append(done, v)
			}
			delete(t.visits, key)
		}
	}
	t.mu.Unlock()
	if dispatch {
		for _, v := range done {
			visitSummaryDispatch(v)
		}
	}
	return done
}

// StartVisitMergeMonitor flushes visit summaries as visits go quiet.
// Reads live config via the tracker state each tick; runs for the
// process lifetime (same pattern as the disconnect monitor).
func StartVisitMergeMonitor() {
	go func() {
		ticker := time.NewTicker(30 * time.Second)
		for range ticker.C {
			visitMerge.flushExpired(time.Now())
		}
	}()
}

// visitSummaryDispatch is the summary sender; tests stub it so unit
// tests never deliver through real configured channels.
var visitSummaryDispatch = dispatchVisitSummary

// dispatchVisitSummary sends the one closing summary for a visit. It
// bypasses cooldown/hourly cap — it is the second half of an alert
// that already passed every gate — but the unified silence gate
// applies: a mute or quiet hours started after the first ring holds
// the summary back, and the ledger entry keeps the count visible
// instead of losing it silently.
func dispatchVisitSummary(v *visitState) {
	lang := notifyLang()
	minutes := int(v.last.Sub(v.first).Round(time.Minute) / time.Minute)
	if minutes < 1 {
		minutes = 1
	}
	total := v.merged + 1
	title := fmt.Sprintf(pick(lang, "%s · %s 持续活动", "%s · %s still active"), v.camera, v.label)
	body := fmt.Sprintf(pick(lang,
		"%s 的 %s 持续了约 %d 分钟，共触发 %d 次；期间的重复提醒已合并为这一条。",
		"%s on %s was active for about %d minutes (%d triggers); repeats were merged into this one summary."),
		v.camera, v.label, minutes, total)
	args := map[string]string{
		"camera": v.camera, "label": v.label,
		"minutes": fmt.Sprintf("%d", minutes), "total": fmt.Sprintf("%d", total),
	}
	event := summaryEvent(body, v.first)
	event.Camera = v.camera
	event.Label = v.label
	event.Extra.GenAITitle = title
	event.Extra.CameraName = v.camera

	label := "到访汇总 · " + v.camera + " " + v.label
	if drop := summarySilenceGate([]string{v.camera}, time.Now()); drop != nil {
		log.Info().Str("camera", v.camera).Str("reason_code", drop.reason).
			Msg("Visit summary dropped - silence gate")
		recordSystemEntryCoded(event, nil, label+" · "+drop.suffix, drop.reason,
			"visit_summary", mergeArgs(args, drop.args), "visit_summary_title", args)
		return
	}
	senders := allAlertSenders()
	if len(senders) == 0 {
		recordSystemEntryCoded(event, nil, label+" · 没有可用渠道", ReasonNoEligibleProvider,
			"visit_summary", args, "visit_summary_title", args)
		return
	}
	config.Internal.Status.LastNotification = time.Now()
	names := senderNames(senders)
	results := deliverToSenders(senders, event, nil)
	entry := baseEntry(event)
	entry.Kind = KindSummary
	entry.Detail = strings.Join(names, ", ") + " · " + label
	entry.DetailCode = "visit_summary"
	entry.DetailArgs = mergeArgs(args, map[string]string{"providers": strings.Join(names, ", ")})
	entry.TitleCode = "visit_summary_title"
	entry.TitleArgs = args
	entry.Gates = []GateOutcome{{Gate: "visit_merge", Outcome: GatePass, Detail: "summary"},
		{Gate: "delivery", Outcome: deliveryGateOutcome(results), Detail: deliveryDetail(results)}}
	recordDispatch(entry, results)
	log.Info().Str("camera", v.camera).Int("total", total).Msg("Visit summary dispatched")
}
