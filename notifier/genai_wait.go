package notifier

import (
	"encoding/json"
	"io"
	"os"
	"path/filepath"
	"sync"
	"time"

	"github.com/rs/zerolog/log"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/controls"
	"github.com/izerok/frigate-notify-plus/models"
)

// Send-after-GenAI holds (v0.2.0 WS-B B6).
//
// A profile with send_after_genai does not receive the initial alert.
// Instead the alert is held here, keyed by review ID, until the review's
// GenAI metadata arrives; the held profiles then receive ONE notification
// carrying the GenAI content (for Telegram a single finished message —
// no snapshot-first caption edit). Profiles without the flag are
// unaffected and send immediately, and the GenAI update dispatch
// excludes held profiles so they never see both.
//
// The hold is bounded by alerts.general.genai.wait_timeout_seconds
// (default 120s): on expiry the held notification is sent without GenAI
// content, so a GenAI outage delays an alert but never swallows it. A
// GenAI update arriving after the timeout fallback takes the normal
// update path for those profiles (Telegram edits the fallback message,
// other channels send the update), so the GenAI text still lands.
//
// Gating: eligibility (filters, routing, switches, mute, cooldown,
// hourly cap) is evaluated once at event time in sendAlert, exactly as
// for an immediate send. At release/fallback the switches and timed
// mutes are re-checked, so silencing during the wait suppresses the held
// notification; cooldown and cap are not re-consumed (the alert already
// counted once).
//
// Pending holds persist to $DATA_DIR/genai_wait.json when a data
// directory is configured, so a restart during the wait resumes with the
// remaining time (an already-expired hold sends its fallback at
// startup). Without a data directory holds are memory-only and a restart
// drops them; the "等待 GenAI" history entry remains as the visible
// record. Sender profiles are re-resolved from the live config at
// dispatch time, so a profile deleted or disabled during the wait (or a
// profile list reordered by a config edit) resolves to whatever now sits
// at that provider/index — the same caveat routing targets carry.

type heldSenderKey struct {
	Name  string `json:"name"`
	Index int    `json:"index"`
}

type heldAlert struct {
	ReviewID string          `json:"review_id"`
	Events   []models.Event  `json:"events"`
	Senders  []heldSenderKey `json:"senders"`
	Deadline time.Time       `json:"deadline"`
	// LedgerID is the held ledger entry this hold was recorded as; the
	// release/timeout/drop entry links back to it as its parent.
	LedgerID string `json:"ledger_id,omitempty"`

	timer *time.Timer `json:"-"`
}

var (
	heldMu    sync.Mutex
	heldByID  = make(map[string]*heldAlert)
	heldFile  string
	heldNowFn = time.Now // test seam
)

// SetGenAIWaitFile enables hold persistence and resumes any holds a
// previous run left behind. Call once at startup, after config and the
// switch store are loaded (main wires it next to the history file).
// Pass "" for memory-only holds.
func SetGenAIWaitFile(path string) {
	heldMu.Lock()
	heldFile = path
	var resumed []*heldAlert
	if path != "" {
		if data, err := os.ReadFile(path); err == nil {
			var stored []*heldAlert
			if err := json.Unmarshal(data, &stored); err != nil {
				log.Warn().Err(err).Str("file", path).Msg("Cannot parse GenAI wait file, pending holds dropped")
			} else {
				for _, h := range stored {
					if h.ReviewID == "" || len(h.Events) == 0 || len(h.Senders) == 0 {
						continue
					}
					heldByID[h.ReviewID] = h
					resumed = append(resumed, h)
				}
			}
		} else if !os.IsNotExist(err) {
			log.Warn().Err(err).Str("file", path).Msg("Cannot read GenAI wait file, pending holds dropped")
		}
	}
	heldMu.Unlock()

	for _, h := range resumed {
		remaining := time.Until(h.Deadline)
		if remaining <= 0 {
			log.Info().Str("review_id", h.ReviewID).Msg("GenAI wait expired during downtime, sending held notification")
			go expireHeld(h.ReviewID)
		} else {
			log.Info().Str("review_id", h.ReviewID).Dur("remaining", remaining).Msg("Resuming GenAI wait after restart")
			armHeldTimer(h, remaining)
		}
	}
}

// persistHeldLocked rewrites the hold file from the in-memory map.
// Callers must hold heldMu. Best-effort: a write failure logs and the
// hold continues in memory.
func persistHeldLocked() {
	if heldFile == "" {
		return
	}
	stored := make([]*heldAlert, 0, len(heldByID))
	for _, h := range heldByID {
		stored = append(stored, h)
	}
	data, err := json.Marshal(stored)
	if err != nil {
		log.Warn().Err(err).Msg("Cannot encode GenAI wait state")
		return
	}
	tmp := heldFile + ".tmp"
	if err := os.MkdirAll(filepath.Dir(heldFile), 0o755); err != nil {
		log.Warn().Err(err).Msg("Cannot create GenAI wait directory")
		return
	}
	if err := os.WriteFile(tmp, data, 0o644); err != nil {
		log.Warn().Err(err).Msg("Cannot write GenAI wait state")
		return
	}
	if err := os.Rename(tmp, heldFile); err != nil {
		log.Warn().Err(err).Msg("Cannot replace GenAI wait state")
	}
}

func armHeldTimer(h *heldAlert, d time.Duration) {
	heldMu.Lock()
	defer heldMu.Unlock()
	if heldByID[h.ReviewID] != h {
		return // claimed meanwhile
	}
	if h.timer != nil {
		h.timer.Stop()
	}
	reviewID := h.ReviewID
	h.timer = time.AfterFunc(d, func() { expireHeld(reviewID) })
}

// registerHeld parks an alert for the given sender profiles until its
// GenAI update arrives or the wait bound expires. A second alert for the
// same review merges its sender keys into the existing hold (the first
// alert's events and deadline stand).
func registerHeld(events []models.Event, senders []alertSender, ledgerID string) {
	reviewID := events[0].Extra.ReviewID
	timeout := time.Duration(config.ConfigData.Alerts.General.GenAI.GenAIWaitTimeout()) * time.Second

	heldMu.Lock()
	h, exists := heldByID[reviewID]
	if !exists {
		h = &heldAlert{
			ReviewID: reviewID,
			Events:   events,
			Deadline: heldNowFn().Add(timeout),
			LedgerID: ledgerID,
		}
		heldByID[reviewID] = h
	}
	for _, s := range senders {
		key := heldSenderKey{Name: s.name, Index: s.index}
		found := false
		for _, k := range h.Senders {
			if k == key {
				found = true
				break
			}
		}
		if !found {
			h.Senders = append(h.Senders, key)
		}
	}
	persistHeldLocked()
	heldMu.Unlock()

	if !exists {
		armHeldTimer(h, timeout)
	}
	log.Info().
		Str("review_id", reviewID).
		Strs("providers", senderNames(senders)).
		Dur("timeout", timeout).
		Msg("Holding notification until GenAI data arrives")
}

// peekHeldKeys returns the sender keys held for a review without
// claiming the hold (the GenAI update dispatch excludes them, then
// claims after its gates pass).
func peekHeldKeys(reviewID string) []heldSenderKey {
	heldMu.Lock()
	defer heldMu.Unlock()
	h, ok := heldByID[reviewID]
	if !ok {
		return nil
	}
	return append([]heldSenderKey(nil), h.Senders...)
}

// HasHeld reports whether a review has profiles waiting for its GenAI
// metadata. The events package uses it to still process a GenAI update
// when update_notif is off: the update is the release trigger for the
// held profiles even though no update notification is wanted elsewhere.
func HasHeld(reviewID string) bool {
	heldMu.Lock()
	defer heldMu.Unlock()
	_, ok := heldByID[reviewID]
	return ok
}

// claimHeld removes and returns the hold for a review, stopping its
// timer. Exactly one of release/timeout wins the claim.
func claimHeld(reviewID string) *heldAlert {
	heldMu.Lock()
	defer heldMu.Unlock()
	h, ok := heldByID[reviewID]
	if !ok {
		return nil
	}
	delete(heldByID, reviewID)
	if h.timer != nil {
		h.timer.Stop()
	}
	persistHeldLocked()
	return h
}

// expireHeld is the timeout fallback: send the held notification without
// GenAI content.
func expireHeld(reviewID string) {
	h := claimHeld(reviewID)
	if h == nil {
		return
	}
	log.Info().Str("review_id", reviewID).Msg("GenAI wait timed out, sending held notification without GenAI content")
	dispatchHeld(h, nil, "timeout")
}

// dispatchHeld sends a claimed hold. genaiEvents non-nil is the release
// path (the GenAI-enriched detections); nil is the timeout fallback
// (the original detections). Switches and timed mutes are re-checked so
// silencing during the wait suppresses the send. Every outcome is
// recorded in the ledger, linked to the held entry.
func dispatchHeld(h *heldAlert, genaiEvents []models.Event, phase string) {
	events := genaiEvents
	if events == nil {
		events = h.Events
	}
	if len(events) == 0 {
		return
	}
	lead := events[0]
	if IsAcked(h.ReviewID) {
		// Ack wins over the timeout fallback too.
		recordAckedHeldDrop(h)
		return
	}
	parentID := h.LedgerID
	if parentID == "" {
		parentID = latestEntryID(h.ReviewID, KindHeld)
	}
	drop := func(names []string, reason string, args map[string]string) {
		entry := heldEntry(lead, names, "dropped")
		entry.ParentID = parentID
		entry.ReasonCode = reason
		entry.ReasonArgs = args
		if reason == ReasonMutedGlobal || reason == ReasonMutedCamera {
			// A held first alert swallowed by a mute is not an
			// update and not a plain new alert: name it, so the
			// ledger does not read like either.
			until := ""
			if raw := args["muted_until"]; raw != "" {
				if t, err := time.Parse(time.RFC3339, raw); err == nil {
					until = t.Format("15:04")
				}
			}
			entry.DetailCode = "held_muted"
			entry.DetailArgs = map[string]string{"reason_code": reason, "muted_until": args["muted_until"]}
			entry.Detail = "等 GenAI 的这条首发被静默拦下，没有发出去，静默至 " + until
		}
		entry.Result = resultForDecision(DecisionSuppressed, reason)
		entry.Gates = []GateOutcome{{Gate: "genai_hold", Outcome: GateDrop, Detail: reason}}
		prependHistory(entry)
	}

	// Resolve sender profiles from the live config. allAlertSenders
	// already applies the channel-switch gate; a profile deleted or
	// disabled during the wait simply does not resolve.
	want := make(map[heldSenderKey]bool, len(h.Senders))
	for _, k := range h.Senders {
		want[k] = true
	}
	var senders []alertSender
	for _, sender := range allAlertSenders() {
		if want[heldSenderKey{Name: sender.name, Index: sender.index}] {
			senders = append(senders, sender)
		}
	}
	names := senderNames(senders)
	if len(senders) == 0 {
		log.Info().Str("review_id", h.ReviewID).Str("reason_code", ReasonChannelSwitchOff).Msg("Held notification dropped - no held profile resolves anymore")
		drop(names, ReasonChannelSwitchOff, nil)
		return
	}

	// Re-route with the threat level as now known: at hold time GenAI
	// had not judged the event, so a max_threat rule could not match
	// and a min_threat rule matched only by fallback. The recompute can
	// only narrow the held set (profiles that were not held already
	// received the initial alert); if it narrows to nobody — strict
	// no_match, or the matching rules target other profiles — the hold
	// drops here and the ledger entry carries the explanation.
	kept, routing := applyRoutingExplain(senders, events)
	if len(kept) == 0 {
		log.Info().Str("review_id", h.ReviewID).Str("reason_code", ReasonRoutingNoTarget).Msg("Held notification dropped - routing with known threat selects no held profile")
		entry := heldEntry(lead, names, "dropped")
		entry.ParentID = parentID
		entry.ReasonCode = ReasonRoutingNoTarget
		entry.ReasonArgs = map[string]string{"matched_rules": joinComma(routing.MatchedRules)}
		if routing.NoMatch != "" {
			entry.ReasonArgs["no_match"] = routing.NoMatch
		}
		entry.Result = resultForDecision(DecisionSuppressed, ReasonRoutingNoTarget)
		entry.Routing = routing
		entry.Gates = []GateOutcome{
			{Gate: "genai_hold", Outcome: GatePass, Detail: phase},
			{Gate: "routing", Outcome: GateDrop, Detail: ReasonRoutingNoTarget},
		}
		prependHistory(entry)
		return
	}
	senders = kept
	names = senderNames(senders)

	if !controls.GlobalEnabled() {
		log.Info().Str("review_id", h.ReviewID).Str("reason_code", ReasonGlobalSwitchOff).Msg("Held notification dropped - global switch off at send time")
		drop(names, ReasonGlobalSwitchOff, nil)
		return
	}
	if !controls.CameraEnabled(lead.Camera) {
		log.Info().Str("review_id", h.ReviewID).Str("reason_code", ReasonCameraSwitchOff).Msg("Held notification dropped - camera switch off at send time")
		drop(names, ReasonCameraSwitchOff, nil)
		return
	}
	if !controls.InstantEnabled() {
		log.Info().Str("review_id", h.ReviewID).Str("reason_code", ReasonInstantSwitchOff).Msg("Held notification dropped - instant switch off at send time")
		drop(names, ReasonInstantSwitchOff, nil)
		return
	}
	if muted, until := GlobalMuted(); muted {
		log.Info().Str("review_id", h.ReviewID).Str("reason_code", ReasonMutedGlobal).Msg("Held notification dropped - global timed mute at send time")
		drop(names, ReasonMutedGlobal, map[string]string{"muted_until": until.Format(time.RFC3339)})
		return
	}
	if muted, until := IsMuted(lead.Camera); muted {
		log.Info().Str("review_id", h.ReviewID).Str("camera", lead.Camera).Str("reason_code", ReasonMutedCamera).Msg("Held notification dropped - camera muted at send time")
		drop(names, ReasonMutedCamera, map[string]string{"muted_until": until.Format(time.RFC3339)})
		return
	}

	config.Internal.Status.LastNotification = time.Now()

	var snapshot io.Reader
	for _, event := range events {
		if event.HasSnapshot {
			snapshot = GetSnapshot(event)
			break
		}
	}
	event := setExtras(events)
	var snap []byte
	if snapshot != nil {
		snap, _ = io.ReadAll(snapshot)
	} else {
		event.HasSnapshot = false
	}
	entryID := newLedgerID(time.Now())
	// Only the timeout fallback (the plain alert, sent without
	// GenAI content) may queue for redelivery; the GenAI-enriched
	// release is a GenAI update and never queues.
	results := deliverAndQueue(senders, event, snap, queueContext{
		kind: queueKindAlert, eligible: phase == "timeout", parentID: entryID,
	})
	entry := heldEntry(lead, names, phase)
	entry.ID = entryID
	entry.ParentID = parentID
	entry.Routing = routing
	entry.Gates = []GateOutcome{
		{Gate: "genai_hold", Outcome: GatePass, Detail: phase},
		{Gate: "routing", Outcome: GatePass, Detail: routingGateDetail(routing)},
		{Gate: "delivery", Outcome: deliveryGateOutcome(results), Detail: deliveryDetail(results)},
	}
	recordDispatch(entry, results)
}
