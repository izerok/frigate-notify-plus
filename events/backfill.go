package events

import (
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/rs/zerolog/log"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
	"github.com/izerok/frigate-notify-plus/notifier"
	"github.com/izerok/frigate-notify-plus/util"
)

// MQTT review backfill (opt-in, alerts.general.mqtt_backfill.enabled,
// default off): MQTT delivery here is QoS 0 with no persistent
// session, so reviews Frigate publishes while the broker connection
// is down are simply gone. On every (re)connect — the first connect
// covers process startup — the gap since the last review we saw is
// fetched once from the Frigate WebAPI and replayed through the
// normal review path, so current switches, mutes, filters, cooldown
// and merge all re-check exactly as for a live review.
//
// Bounds, so recovery can never burst: reviews older than 45 minutes
// (the same stale limit the polling path uses) count as expired and
// are not replayed; at most backfillReplayCap reviews replay one by
// one and the rest fold into a single summary; reviews the ledger
// already knows are skipped, so nothing rings twice. With the
// toggle off none of this runs and no state file is written.

const (
	backfillMaxAge    = 45 * time.Minute
	backfillReplayCap = 5
	backfillFetchCap  = 200
	// The fetch window never reaches further back than this, however
	// old the watermark is, so a long-dead install cannot pull an
	// unbounded review list on reconnect. Reviews between the
	// watermark and this floor are beyond the 45-minute replay age
	// anyway; the expired count covers what the fetch returned.
	backfillFetchFloor = 6 * time.Hour
)

type backfillState struct {
	LastReviewTime float64                  `json:"last_review_time"`
	LastResult     *notifier.BackfillStatus `json:"last_result,omitempty"`
}

var (
	backfillRunMu     sync.Mutex // single-flight for a whole pass
	backfillMu        sync.Mutex // state below; never held across IO or replay
	backfillFile      string
	backfillWatermark float64 // unix seconds of the newest review seen
	backfillDownSince time.Time
	backfillLoaded    bool
)

// SetBackfillStateFile wires persistence (DataDir/mqtt_backfill.json).
// The file is only created while backfill is enabled.
func SetBackfillStateFile(path string) {
	backfillMu.Lock()
	backfillFile = path
	backfillMu.Unlock()
}

func backfillEnabled() bool {
	return config.ConfigData.Alerts.General.MQTTBackfillOn() &&
		config.ConfigData.Frigate.MQTT.Enabled &&
		strings.EqualFold(config.ConfigData.App.Mode, "reviews")
}

// noteReviewSeen advances the in-memory watermark for every live
// review. Persistence happens on backfill runs and, while enabled,
// here too — a crash during the outage must not lose the position.
func noteReviewSeen(startTime float64) {
	if startTime <= 0 {
		return
	}
	backfillMu.Lock()
	if startTime > backfillWatermark {
		backfillWatermark = startTime
		if backfillEnabled() {
			saveBackfillLocked()
		}
	}
	backfillMu.Unlock()
}

// noteMQTTDown stamps the outage start for the result sentence.
func noteMQTTDown() {
	backfillMu.Lock()
	if backfillDownSince.IsZero() {
		backfillDownSince = time.Now()
	}
	backfillMu.Unlock()
}

func loadBackfillLocked() {
	if backfillLoaded {
		return
	}
	backfillLoaded = true
	if backfillFile == "" {
		return
	}
	data, err := os.ReadFile(backfillFile)
	if err != nil {
		return
	}
	var st backfillState
	if json.Unmarshal(data, &st) != nil {
		return
	}
	if st.LastReviewTime > backfillWatermark {
		backfillWatermark = st.LastReviewTime
	}
	if st.LastResult != nil {
		notifier.SetBackfillStatus(*st.LastResult)
	}
}

func saveBackfillLocked() {
	if backfillFile == "" {
		return
	}
	st := backfillState{LastReviewTime: backfillWatermark}
	if last := notifier.GetBackfillStatus(); !last.LastCheckAt.IsZero() || !last.LastErrorAt.IsZero() {
		st.LastResult = &last
	}
	data, err := json.Marshal(st)
	if err != nil {
		return
	}
	if err := os.MkdirAll(filepath.Dir(backfillFile), 0o755); err != nil {
		return
	}
	tmp := backfillFile + ".tmp"
	_ = os.Remove(tmp) // a stale tmp must not keep its old mode
	if os.WriteFile(tmp, data, 0o600) == nil {
		_ = os.Rename(tmp, backfillFile)
	}
}

// recordBackfillFailure persists a failed attempt into the status
// snapshot (last successful counts untouched) so the console never
// presents the previous result as if it were just checked. The
// watermark does not advance, so the next reconnect retries the
// same gap.
func recordBackfillFailure(category string, at time.Time, downMinutes int) {
	notifier.RecordBackfillFailure(category, at, downMinutes)
	backfillMu.Lock()
	saveBackfillLocked()
	backfillMu.Unlock()
}

// maybeBackfill runs one backfill pass after an MQTT (re)connect.
// Safe to call on every connect: disabled, wrong mode or an
// already-running pass all return immediately.
func maybeBackfill() {
	if !backfillEnabled() {
		return
	}
	if !backfillRunMu.TryLock() {
		return
	}
	defer backfillRunMu.Unlock()
	backfillMu.Lock()
	loadBackfillLocked()
	now := time.Now()
	downSince := backfillDownSince
	backfillDownSince = time.Time{}
	watermark := backfillWatermark
	backfillMu.Unlock()

	after := watermark
	if after <= 0 {
		after = float64(now.Add(-backfillMaxAge).Unix())
	}
	if floor := float64(now.Add(-backfillFetchFloor).Unix()); after < floor {
		after = floor
	}
	downMinutes := 0
	switch {
	case !downSince.IsZero():
		downMinutes = int(now.Sub(downSince).Minutes())
	case watermark > 0:
		downMinutes = int(now.Sub(time.Unix(int64(watermark), 0)).Minutes())
	}
	if downMinutes < 0 {
		downMinutes = 0
	}

	url := config.ConfigData.Frigate.Server + "/api/review?include_thumbnails=0&limit=" +
		strconv.Itoa(backfillFetchCap) + "&after=" + strconv.FormatFloat(after, 'f', 6, 64)
	response, err := util.HTTPGet(url, config.ConfigData.Frigate.Insecure, "", config.ConfigData.Frigate.Headers...)
	if err != nil {
		log.Warn().Err(err).Msg("MQTT backfill: review fetch failed, will retry on next reconnect")
		recordBackfillFailure("fetch_failed", now, downMinutes)
		return
	}
	var reviews []models.Review
	if err := json.Unmarshal([]byte(response), &reviews); err != nil {
		log.Warn().Err(err).Msg("MQTT backfill: review fetch undecodable")
		recordBackfillFailure("undecodable", now, downMinutes)
		return
	}
	sort.Slice(reviews, func(i, j int) bool { return reviews[i].StartTime < reviews[j].StartTime })

	st := notifier.BackfillStatus{Enabled: true, LastCheckAt: now, DownMinutes: downMinutes}
	if len(reviews) >= backfillFetchCap {
		// The pull hit its cap: reviews older than the newest
		// backfillFetchCap in the gap were not pulled at all, so
		// the counts below are a floor, not the whole outage.
		st.FetchTruncated = true
		st.FetchLimit = backfillFetchCap
	}
	plan := planBackfill(reviews, now, func(id string) bool {
		return notifier.ReviewKnown(id) || reviewNotified(id)
	})
	st.Recovered = len(plan.replay)
	st.Skipped = plan.skipped
	st.Expired = plan.expired
	st.Overflow = plan.overflow
	backfillMu.Lock()
	if plan.watermark > backfillWatermark {
		backfillWatermark = plan.watermark
	}
	backfillMu.Unlock()
	for _, review := range plan.replay {
		// Full live path: filters, switches and mutes re-check
		// against the CURRENT state, and the ledger entry is
		// marked as recovered-from-outage.
		processReviewFrom(review, true)
	}
	overflowCameras := plan.overflowCameras
	if st.Overflow > 0 {
		// Record every overflow review in the ledger BEFORE the
		// summary tells the user to look there, and report the
		// recorded count so summary and ledger cannot disagree.
		// The watermark already passed these reviews; without the
		// entries they would be permanently invisible.
		recorded := notifier.RecordBackfillOverflowReviews(plan.overflowReviews)
		if recorded != st.Overflow {
			log.Warn().Int("overflow", st.Overflow).Int("recorded", recorded).
				Msg("MQTT backfill overflow ledger count differs from plan")
			st.Overflow = recorded
		}
		if st.Overflow > 0 {
			notifier.SendBackfillOverflowSummary(st.Overflow, overflowCameras)
		}
	}
	notifier.RecordBackfillResult(st)
	backfillMu.Lock()
	saveBackfillLocked()
	backfillMu.Unlock()
	log.Info().Int("fetched", len(reviews)).Int("recovered", st.Recovered).
		Int("skipped", st.Skipped).Int("expired", st.Expired).Int("overflow", st.Overflow).
		Msg(fmt.Sprintf("MQTT backfill pass done (after %.0f)", after))
}

// backfillPlan is the classified outcome of one fetch: which
// reviews replay, and the three counts the result sentence reports.
type backfillPlan struct {
	replay          []models.Review
	skipped         int
	expired         int
	overflow        int
	overflowReviews []models.Review
	overflowCameras []string
	watermark       float64
}

// planBackfill classifies fetched reviews (oldest first) without
// side effects: too old to replay, already known to the ledger,
// replay (capped), or overflow into the one summary.
func planBackfill(reviews []models.Review, now time.Time, known func(string) bool) backfillPlan {
	var plan backfillPlan
	seenCam := map[string]bool{}
	for _, review := range reviews {
		if review.StartTime > plan.watermark {
			plan.watermark = review.StartTime
		}
		switch {
		case now.Sub(time.Unix(int64(review.StartTime), 0)) >= backfillMaxAge:
			plan.expired++
		case known(review.ID):
			plan.skipped++
		case len(plan.replay) < backfillReplayCap:
			plan.replay = append(plan.replay, review)
		default:
			plan.overflow++
			plan.overflowReviews = append(plan.overflowReviews, review)
			if review.Camera != "" && !seenCam[review.Camera] {
				seenCam[review.Camera] = true
				plan.overflowCameras = append(plan.overflowCameras, review.Camera)
			}
		}
	}
	sort.Strings(plan.overflowCameras)
	return plan
}
