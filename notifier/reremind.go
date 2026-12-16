package notifier

import (
	"fmt"
	"slices"
	"sync"
	"time"

	"github.com/rs/zerolog/log"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
)

// Unacknowledged Critical re-reminders (alerts.general.threat_reremind).
//
// The safe subset, by design: Critical threat only, off by default, at
// most 3 repeats per review spaced at least 5 minutes apart, at most 8
// concurrent chains, and a hard global ceiling of 6 re-reminders per
// rolling hour across all reviews (not configurable). A chain arms only
// after a Critical alert/escalation/GenAI update was actually delivered
// to at least one channel, arms at most once per review (later updates
// never reset the timer or the count), and stops immediately on ack,
// mute (camera or global), the feature being switched off, any send
// gate dropping a repeat, or the count running out. Every repeat is a
// fresh alert through the normal sendAlert funnel — switches, mutes,
// quiet hours, routing and the hourly cap all apply — and lands in the
// ledger as kind=reremind. Chains are in-memory only: a restart drops
// them (fail-silent, never a surprise burst after an upgrade).
const (
	maxReremindChains     = 8
	maxReremindPerHour    = 6
	reremindThreatLevel   = 2 // Critical only; Suspicious never re-reminds
	ReasonReremindOff     = "reremind_disabled"
	ReasonReremindRateCap = "reremind_rate_cap"
)

type reremindChain struct {
	events []models.Event
	camera string
	sent   int
	timer  *time.Timer
}

var (
	reremindMu     sync.Mutex
	reremindChains = make(map[string]*reremindChain)
	// reremindArmed remembers reviews that already had a chain, so a
	// later Critical update for the same review cannot arm a second
	// one. Same in-memory lifetime as the escalation claim map.
	reremindArmed  = make(map[string]bool)
	reremindSentAt []time.Time
)

// reremindNow is a seam for tests; reremindDispatch overrides the
// repeat dispatch in tests (nil means the real sendAlert funnel).
var reremindNow = time.Now
var reremindDispatch func(events []models.Event, n, max int, onOutcome func(decision string))

func dispatchReremind(events []models.Event, n, max int, onOutcome func(decision string)) {
	if reremindDispatch != nil {
		reremindDispatch(events, n, max, onOutcome)
		return
	}
	sendAlert(events, sendOptions{
		bypassCooldown: true,
		skipEscalation: true,
		isReremind:     true,
		reremindN:      n,
		reremindMax:    max,
		onOutcome:      onOutcome,
	})
}

func reremindConfig() models.ThreatReremind {
	return config.ConfigData.Alerts.General.ThreatReremind
}

// armReremindIfNeeded starts a re-reminder chain for a just-delivered
// Critical dispatch. Called from sendAlert's finish path only when at
// least one channel accepted the alert.
func armReremindIfNeeded(events []models.Event) {
	if len(events) == 0 || events[0].Extra.ReviewID == "" {
		return
	}
	cfg := reremindConfig()
	if !cfg.EnabledOrDefault() {
		return
	}
	maxThreat := 0
	for _, event := range events {
		if level := threatLevel(event); level > maxThreat {
			maxThreat = level
		}
	}
	if maxThreat < reremindThreatLevel {
		return
	}
	reviewID := events[0].Extra.ReviewID
	if IsAcked(reviewID) {
		return
	}
	reremindMu.Lock()
	defer reremindMu.Unlock()
	if reremindArmed[reviewID] || len(reremindChains) >= maxReremindChains {
		return
	}
	reremindArmed[reviewID] = true
	fresh := slices.Clone(events)
	for i := range fresh {
		fresh[i].Extra.IsGenAIUpdate = false
	}
	chain := &reremindChain{events: fresh, camera: events[0].Camera}
	reremindChains[reviewID] = chain
	chain.timer = time.AfterFunc(time.Duration(cfg.IntervalOrDefault())*time.Minute, func() {
		fireReremind(reviewID)
	})
	log.Info().Str("review_id", reviewID).Str("camera", chain.camera).
		Int("interval_minutes", cfg.IntervalOrDefault()).
		Int("max_reminders", cfg.MaxOrDefault()).
		Msg("Critical re-reminder armed (unacknowledged)")
}

// cancelReremind stops a review's chain without a ledger entry of its
// own: the ack/mute action that caused the stop is already recorded.
// Returns whether a chain was active.
func cancelReremind(reviewID string) bool {
	reremindMu.Lock()
	defer reremindMu.Unlock()
	chain, ok := reremindChains[reviewID]
	if !ok {
		return false
	}
	if chain.timer != nil {
		chain.timer.Stop()
	}
	delete(reremindChains, reviewID)
	return true
}

// cancelReremindsForCamera stops every chain for one camera ("" stops
// all, for the global mute).
func cancelReremindsForCamera(camera string) {
	reremindMu.Lock()
	defer reremindMu.Unlock()
	for reviewID, chain := range reremindChains {
		if camera == "" || chain.camera == camera {
			if chain.timer != nil {
				chain.timer.Stop()
			}
			delete(reremindChains, reviewID)
		}
	}
}

// stopReremindLocked removes a chain and records why in the ledger.
// Callers hold reremindMu; the entry write takes historyMu only.
func stopReremindLocked(reviewID string, chain *reremindChain, reason, detail string) {
	if chain.timer != nil {
		chain.timer.Stop()
	}
	delete(reremindChains, reviewID)
	entry := baseEntry(chain.events[0])
	entry.Kind = KindReremind
	entry.IsGenAIUpdate = false
	entry.ParentID = latestEntryID(reviewID, KindAlert, KindEscalation, KindGenAIUpdate, KindReremind)
	entry.Gates = []GateOutcome{{Gate: "reremind", Outcome: GateDrop, Detail: reason}}
	recordSuppressedEntry(entry, reason, map[string]string{
		"sent": fmt.Sprintf("%d", chain.sent),
	}, detail)
	log.Info().Str("review_id", reviewID).Str("reason_code", reason).
		Int("sent", chain.sent).Msg("Critical re-reminder chain stopped")
}

// reremindRateOKLocked reports whether the global 6/hour ceiling has
// room, pruning stamps older than an hour. Callers hold reremindMu.
func reremindRateOKLocked(now time.Time) bool {
	cutoff := now.Add(-time.Hour)
	kept := reremindSentAt[:0]
	for _, at := range reremindSentAt {
		if at.After(cutoff) {
			kept = append(kept, at)
		}
	}
	reremindSentAt = kept
	return len(reremindSentAt) < maxReremindPerHour
}

// fireReremind runs one repeat: re-read the config and the ack/mute
// state (the world may have changed during the interval), then dispatch
// a fresh alert. Any gate drop inside sendAlert stops the chain via the
// outcome callback; a delivered repeat schedules the next one until the
// configured maximum.
func fireReremind(reviewID string) {
	reremindMu.Lock()
	chain, ok := reremindChains[reviewID]
	if !ok {
		reremindMu.Unlock()
		return
	}
	cfg := reremindConfig()
	switch {
	case !cfg.EnabledOrDefault():
		stopReremindLocked(reviewID, chain, ReasonReremindOff, "高威胁再提醒已关闭，停止提醒")
		reremindMu.Unlock()
		return
	case IsAcked(reviewID):
		stopReremindLocked(reviewID, chain, ReasonAckedSuppressed, "已确认，停止再提醒")
		reremindMu.Unlock()
		return
	case chain.sent >= cfg.MaxOrDefault():
		// The maximum was lowered mid-chain; the repeats already sent
		// are the whole story, no extra entry.
		delete(reremindChains, reviewID)
		reremindMu.Unlock()
		return
	}
	if muted, _ := GlobalMuted(); muted {
		stopReremindLocked(reviewID, chain, ReasonMutedGlobal, "全部静默中，停止再提醒")
		reremindMu.Unlock()
		return
	}
	if muted, _ := IsMuted(chain.camera); muted {
		stopReremindLocked(reviewID, chain, ReasonMutedCamera, "相机静默中，停止再提醒")
		reremindMu.Unlock()
		return
	}
	now := reremindNow()
	if !reremindRateOKLocked(now) {
		stopReremindLocked(reviewID, chain, ReasonReremindRateCap, "再提醒已达全局每小时上限，停止提醒")
		reremindMu.Unlock()
		return
	}
	reremindSentAt = append(reremindSentAt, now)
	chain.sent++
	n, max := chain.sent, cfg.MaxOrDefault()
	events := slices.Clone(chain.events)
	reremindMu.Unlock()

	label := fmt.Sprintf("【再提醒 %d/%d】", n, max)
	if config.ConfigData.Alerts.General.Language == "en" {
		label = fmt.Sprintf("[Re-reminder %d/%d] ", n, max)
	}
	for i := range events {
		events[i].Extra.ReremindCount = n
		events[i].Extra.ReremindMax = max
		if events[i].Extra.GenAITitle != "" {
			events[i].Extra.GenAITitle = label + events[i].Extra.GenAITitle
		} else {
			events[i].Extra.GenAITitle = label
		}
	}
	log.Info().Str("review_id", reviewID).Int("n", n).Int("max", max).
		Msg("Critical re-reminder firing (still unacknowledged)")
	dispatchReremind(events, n, max, func(decision string) {
		reremindMu.Lock()
		defer reremindMu.Unlock()
		chain, ok := reremindChains[reviewID]
		if !ok {
			return // acked/muted while delivering; that stop already won
		}
		if decision != DecisionSent && decision != DecisionPartial {
			// A gate dropped the repeat (switch/mute/quiet/cap/no
			// channel): stop, do not queue a retry. The suppressed
			// ledger entry from sendAlert already says why.
			delete(reremindChains, reviewID)
			log.Info().Str("review_id", reviewID).Str("decision", decision).
				Msg("Critical re-reminder dropped by a gate, chain stopped")
			return
		}
		if chain.sent >= reremindConfig().MaxOrDefault() {
			delete(reremindChains, reviewID)
			log.Info().Str("review_id", reviewID).Int("sent", chain.sent).
				Msg("Critical re-reminder chain exhausted")
			return
		}
		interval := time.Duration(reremindConfig().IntervalOrDefault()) * time.Minute
		chain.timer = time.AfterFunc(interval, func() { fireReremind(reviewID) })
	})
}

// clearRereminds forgets every chain and claim. Used by tests.
func clearRereminds() {
	reremindMu.Lock()
	defer reremindMu.Unlock()
	for _, chain := range reremindChains {
		if chain.timer != nil {
			chain.timer.Stop()
		}
	}
	reremindChains = make(map[string]*reremindChain)
	reremindArmed = make(map[string]bool)
	reremindSentAt = nil
}

// activeRereminds reports the live chain count. Used by tests.
func activeRereminds() int {
	reremindMu.Lock()
	defer reremindMu.Unlock()
	return len(reremindChains)
}
