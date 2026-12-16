package notifier

import (
	"crypto/hmac"
	"crypto/rand"
	"crypto/sha256"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"time"

	"github.com/rs/zerolog/log"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
)

// Unified notification actions (v0.3.0 WS-B).
//
// One action model behind every channel's buttons: acknowledge a review,
// snooze/silence a camera, silence everything, restore, and (v0.4.0
// WS-B) mark a review useful / false_alarm for the feedback loop. Telegram renders
// it as an inline keyboard (fn1: callback_data, taps arrive by outbound
// long polling); ntfy and Gotify render it as http action buttons the
// phone/browser executes against POST /api/v1/actions/callback, carrying
// a short-lived HMAC token; Bark has no buttons and only receives the
// in-place update/delete sync when an alert is acknowledged elsewhere.
//
// Semantics:
//   - ack is per review: it cancels a pending send_after_genai hold,
//     suppresses later GenAI escalation for that review, syncs the
//     Bark/ntfy copies, and is written back onto the ledger entry.
//     Ack wins races: a held release or escalation that finds the
//     review acked records acked_suppressed instead of sending.
//   - snooze (30m) / silence (1h) / silence_morning (until 07:00) /
//     silence_all (global 1h) / restore all land on the existing timed
//     mute layer, never on the HomeKit/MQTT control switches.
//   - Every applied action is recorded in the ledger (kind=action).
//
// The signing secret lives in actions_secret (0600) next to the config
// and is deliberately NOT part of state backups: restoring a backup on
// another machine must not resurrect old buttons, so buttons issued
// before a restore stop working afterwards. Ack state (ack.json, 7-day
// TTL) is likewise excluded from backups.

// Action kinds, mirroring models.Action* config values.
const (
	ActionAck            = models.ActionAck
	ActionSnooze         = models.ActionSnooze
	ActionSilence        = models.ActionSilence
	ActionSilenceMorning = models.ActionSilenceMorning
	ActionSilenceAll     = models.ActionSilenceAll
	ActionRestore        = models.ActionRestore
	ActionUseful         = models.ActionUseful
	ActionFalseAlarm     = models.ActionFalseAlarm
)

// DefaultActionButtons is the ntfy/Gotify button set when a profile does
// not configure its own (ntfy hard-caps at 3 action buttons).
var DefaultActionButtons = []string{ActionAck, ActionSilence, ActionSilenceMorning}

// DefaultTelegramButtons keeps the pre-WS-B Telegram keyboard when a
// profile does not configure its own set.
var DefaultTelegramButtons = []string{ActionSilence, ActionSilenceMorning, ActionSilenceAll}

// actionTokenTTL bounds how long an issued button stays tappable.
const actionTokenTTL = 72 * time.Hour

// ackTTL bounds ack memory; reviews older than this cannot escalate or
// release a hold anyway.
const ackTTL = 7 * 24 * time.Hour

// Action is one button tap, however it arrived.
type Action struct {
	Kind     string
	Camera   string
	ReviewID string
	// Via names the rendering channel for signed tokens ("ntfy",
	// "gotify"); empty for direct ApplyAction calls, where the caller
	// passes via separately.
	Via string
}

// ActionResult reports the state after an action was applied (or found
// already applied, for idempotent repeats).
type ActionResult struct {
	Kind       string     `json:"kind"`
	Camera     string     `json:"camera,omitempty"`
	ReviewID   string     `json:"review_id,omitempty"`
	Acked      bool       `json:"acked,omitempty"`
	Feedback   string     `json:"feedback,omitempty"`
	MutedUntil *time.Time `json:"muted_until,omitempty"`
	Already    bool       `json:"already,omitempty"`
	State      string     `json:"state"`
}

func validActionKind(kind string) bool {
	switch kind {
	case ActionAck, ActionSnooze, ActionSilence, ActionSilenceMorning, ActionSilenceAll, ActionRestore, ActionUseful, ActionFalseAlarm:
		return true
	}
	return false
}

// actionButtonsFor resolves a profile's configured button set, falling
// back to the provider default, dropping unknown/duplicate entries and
// capping at max (config validation rejects those, this is belt and
// braces for hand-edited state).
func actionButtonsFor(configured, defaults []string, max int) []string {
	src := configured
	if len(src) == 0 {
		src = defaults
	}
	seen := map[string]bool{}
	var out []string
	for _, kind := range src {
		if !validActionKind(kind) || seen[kind] {
			continue
		}
		seen[kind] = true
		out = append(out, kind)
		if len(out) >= max {
			break
		}
	}
	return out
}

// dropDisabledFeedbackKinds removes useful/false_alarm from a button
// set while the feedback loop is disabled, so a profile that selected
// them stops rendering dead buttons. Default sets never contain them.
func dropDisabledFeedbackKinds(kinds []string) []string {
	if FeedbackEnabled() {
		return kinds
	}
	out := kinds[:0:0]
	for _, kind := range kinds {
		if kind == ActionUseful || kind == ActionFalseAlarm {
			continue
		}
		out = append(out, kind)
	}
	return out
}

// --- secret + ack state -------------------------------------------------

type ackRecord struct {
	At     time.Time `json:"at"`
	Via    string    `json:"via"`
	Camera string    `json:"camera,omitempty"`
}

var (
	actionsMu     sync.Mutex
	actionsDir    string // directory holding actions_secret + ack.json; "" = memory only
	actionSecret  []byte
	ackByReview   = map[string]ackRecord{}
	seenNonces    = map[string]time.Time{} // nonce -> token expiry
	actionNowFunc = time.Now               // test seam
)

// SetActionsStateDir points the action secret and ack store at dir
// (the data directory, or next to the config file in legacy mode) and
// loads any persisted ack state. The secret itself is created lazily
// on first use so a console that never enables buttons writes nothing.
// Pass "" for memory-only state (buttons then die on restart).
func SetActionsStateDir(dir string) {
	actionsMu.Lock()
	defer actionsMu.Unlock()
	actionsDir = dir
	actionSecret = nil
	ackByReview = map[string]ackRecord{}
	if dir == "" {
		return
	}
	data, err := os.ReadFile(filepath.Join(dir, "ack.json"))
	if err != nil {
		if !os.IsNotExist(err) {
			log.Warn().Err(err).Msg("Cannot read ack state, starting empty")
		}
		return
	}
	var stored map[string]ackRecord
	if err := json.Unmarshal(data, &stored); err != nil {
		log.Warn().Err(err).Msg("Cannot parse ack state, starting empty")
		return
	}
	cutoff := actionNowFunc().Add(-ackTTL)
	for reviewID, rec := range stored {
		if rec.At.After(cutoff) {
			ackByReview[reviewID] = rec
		}
	}
}

// actionSecretLocked returns the signing secret, loading or creating
// actions_secret (0600) on first use. Callers must hold actionsMu.
func actionSecretLocked() ([]byte, error) {
	if len(actionSecret) > 0 {
		return actionSecret, nil
	}
	if actionsDir != "" {
		path := filepath.Join(actionsDir, "actions_secret")
		if data, err := os.ReadFile(path); err == nil {
			secret, derr := hex.DecodeString(strings.TrimSpace(string(data)))
			if derr == nil && len(secret) >= 32 {
				actionSecret = secret
				return actionSecret, nil
			}
			log.Warn().Msg("actions_secret is unreadable; issuing a new one (old buttons stop working)")
		}
		secret := make([]byte, 32)
		if _, err := rand.Read(secret); err != nil {
			return nil, err
		}
		if err := os.MkdirAll(actionsDir, 0o755); err != nil {
			return nil, err
		}
		if err := os.WriteFile(path, []byte(hex.EncodeToString(secret)+"\n"), 0o600); err != nil {
			return nil, err
		}
		actionSecret = secret
		return actionSecret, nil
	}
	secret := make([]byte, 32)
	if _, err := rand.Read(secret); err != nil {
		return nil, err
	}
	actionSecret = secret
	return actionSecret, nil
}

// ActionsSecretReady reports whether a signing secret exists on disk or
// can be created, for the console status endpoint. It creates the
// secret on first call, like signing does.
func ActionsSecretReady() bool {
	actionsMu.Lock()
	defer actionsMu.Unlock()
	_, err := actionSecretLocked()
	return err == nil
}

// persistAcksLocked rewrites ack.json best-effort. Callers hold actionsMu.
func persistAcksLocked() {
	if actionsDir == "" {
		return
	}
	data, err := json.Marshal(ackByReview)
	if err != nil {
		return
	}
	tmp := filepath.Join(actionsDir, "ack.json.tmp")
	if err := os.MkdirAll(actionsDir, 0o755); err != nil {
		return
	}
	if err := os.WriteFile(tmp, data, 0o600); err != nil {
		log.Warn().Err(err).Msg("Cannot save ack state")
		return
	}
	if err := os.Rename(tmp, filepath.Join(actionsDir, "ack.json")); err != nil {
		log.Warn().Err(err).Msg("Cannot save ack state")
	}
}

// IsAcked reports whether a review was acknowledged (within the TTL).
func IsAcked(reviewID string) bool {
	if reviewID == "" {
		return false
	}
	actionsMu.Lock()
	defer actionsMu.Unlock()
	rec, ok := ackByReview[reviewID]
	if !ok {
		return false
	}
	if rec.At.Before(actionNowFunc().Add(-ackTTL)) {
		delete(ackByReview, reviewID)
		persistAcksLocked()
		return false
	}
	return true
}

// ackInfo returns the stored ack record for a review, if any.
func ackInfo(reviewID string) (ackRecord, bool) {
	actionsMu.Lock()
	defer actionsMu.Unlock()
	rec, ok := ackByReview[reviewID]
	return rec, ok
}

// --- signed tokens ------------------------------------------------------

type actionTokenPayload struct {
	Kind     string `json:"k"`
	Camera   string `json:"c,omitempty"`
	ReviewID string `json:"r,omitempty"`
	Exp      int64  `json:"exp"`
	Nonce    string `json:"n"`
	Via      string `json:"v,omitempty"`
}

// SignActionToken mints one short-lived button token:
// base64url(payload).base64url(HMAC-SHA256). The token is the whole
// credential for the callback endpoint — no console password, no
// cookie — so it expires (72h) and each button carries its own nonce.
func SignActionToken(a Action) (string, error) {
	return signActionTokenAt(a, actionNowFunc(), actionTokenTTL)
}

func signActionTokenAt(a Action, now time.Time, ttl time.Duration) (string, error) {
	if !validActionKind(a.Kind) {
		return "", fmt.Errorf("unknown action kind %q", a.Kind)
	}
	nonce := make([]byte, 12)
	if _, err := rand.Read(nonce); err != nil {
		return "", err
	}
	payload, err := json.Marshal(actionTokenPayload{
		Kind: a.Kind, Camera: a.Camera, ReviewID: a.ReviewID,
		Exp: now.Add(ttl).Unix(), Nonce: hex.EncodeToString(nonce), Via: a.Via,
	})
	if err != nil {
		return "", err
	}
	actionsMu.Lock()
	secret, err := actionSecretLocked()
	actionsMu.Unlock()
	if err != nil {
		return "", err
	}
	mac := hmac.New(sha256.New, secret)
	mac.Write(payload)
	return base64.RawURLEncoding.EncodeToString(payload) + "." +
		base64.RawURLEncoding.EncodeToString(mac.Sum(nil)), nil
}

// verifyActionToken checks signature and expiry and returns the action
// plus its nonce. It does not consume the nonce; ApplySignedAction
// does, so a replayed token reports the current state instead of
// re-applying (a second silence tap must not extend the mute).
func verifyActionToken(token string, now time.Time) (Action, string, error) {
	parts := strings.Split(token, ".")
	if len(parts) != 2 {
		return Action{}, "", fmt.Errorf("malformed action token")
	}
	payload, err := base64.RawURLEncoding.DecodeString(parts[0])
	if err != nil {
		return Action{}, "", fmt.Errorf("malformed action token")
	}
	sig, err := base64.RawURLEncoding.DecodeString(parts[1])
	if err != nil {
		return Action{}, "", fmt.Errorf("malformed action token")
	}
	actionsMu.Lock()
	secret, err := actionSecretLocked()
	actionsMu.Unlock()
	if err != nil {
		return Action{}, "", err
	}
	mac := hmac.New(sha256.New, secret)
	mac.Write(payload)
	if !hmac.Equal(sig, mac.Sum(nil)) {
		return Action{}, "", fmt.Errorf("invalid action token signature")
	}
	var p actionTokenPayload
	if err := json.Unmarshal(payload, &p); err != nil {
		return Action{}, "", fmt.Errorf("malformed action token payload")
	}
	if !validActionKind(p.Kind) {
		return Action{}, "", fmt.Errorf("unknown action kind %q", p.Kind)
	}
	if now.Unix() > p.Exp {
		return Action{}, "", fmt.Errorf("action token expired")
	}
	return Action{Kind: p.Kind, Camera: p.Camera, ReviewID: p.ReviewID, Via: p.Via}, p.Nonce, nil
}

// CallbackBaseURL returns the configured phone-reachable console
// address without a trailing slash, or "" when unset (ntfy/Gotify
// buttons are then not sent).
func CallbackBaseURL() string {
	return strings.TrimRight(strings.TrimSpace(config.ConfigData.Alerts.Actions.CallbackBaseURL), "/")
}

// CallbackURL is the full action-callback endpoint phones POST to.
func CallbackURL() string {
	base := CallbackBaseURL()
	if base == "" {
		return ""
	}
	return base + "/api/v1/actions/callback"
}

// reviewSequenceID is the stable per-review identifier ntfy
// (sequence_id) and Bark (id) use to update/clear the same
// notification in place. It is a hash: the id travels to third-party
// push services and must not carry the camera or event id in clear.
func reviewSequenceID(reviewID string) string {
	sum := sha256.Sum256([]byte("frigate-notify-plus:" + reviewID))
	return "fn-" + hex.EncodeToString(sum[:8])
}

// --- applying actions ---------------------------------------------------

// ApplySignedAction verifies a callback token and applies it once.
// Replaying the same token returns the current state with
// Already=true and changes nothing.
func ApplySignedAction(token, via string) (ActionResult, error) {
	now := actionNowFunc()
	action, nonce, err := verifyActionToken(token, now)
	if err != nil {
		return ActionResult{}, err
	}
	actionsMu.Lock()
	for n, exp := range seenNonces {
		if now.After(exp) {
			delete(seenNonces, n)
		}
	}
	_, replay := seenNonces[nonce]
	if !replay {
		seenNonces[nonce] = now.Add(actionTokenTTL)
	}
	actionsMu.Unlock()
	if replay {
		res := currentActionState(action)
		res.Already = true
		return res, nil
	}
	if action.Via != "" {
		via = action.Via
	}
	return ApplyAction(action, via)
}

// currentActionState describes the state an action refers to without
// changing anything (replay responses, idempotent repeats).
func currentActionState(a Action) ActionResult {
	res := ActionResult{Kind: a.Kind, Camera: a.Camera, ReviewID: a.ReviewID, State: "ok"}
	if a.ReviewID != "" && IsAcked(a.ReviewID) {
		res.Acked = true
		res.State = "acked"
	}
	if rec, ok := FeedbackFor(a.ReviewID); ok {
		res.Feedback = rec.Verdict
		if a.Kind == ActionUseful || a.Kind == ActionFalseAlarm {
			res.State = rec.Verdict
		}
	}
	if muted, until := GlobalMuted(); muted {
		res.MutedUntil = &until
		res.State = "muted_global"
	} else if a.Camera != "" {
		if muted, until := IsMuted(a.Camera); muted {
			res.MutedUntil = &until
			res.State = "muted_camera"
		}
	}
	return res
}

// ApplyAction executes one action from any channel (Telegram fn1 tap,
// signed ntfy/Gotify callback) and records it in the ledger. via names
// the channel for the ledger and the ack record ("telegram", "ntfy",
// "gotify", "console").
func ApplyAction(a Action, via string) (ActionResult, error) {
	if !validActionKind(a.Kind) {
		return ActionResult{}, fmt.Errorf("unknown action kind %q", a.Kind)
	}
	now := actionNowFunc()
	res := ActionResult{Kind: a.Kind, Camera: a.Camera, ReviewID: a.ReviewID, State: "ok"}

	// Feedback verdicts record through MarkFeedback (snapshot +
	// feedback.jsonl + ledger write-back + its own kind=action entry),
	// independent of ack: marking never acks or mutes anything.
	if a.Kind == ActionUseful || a.Kind == ActionFalseAlarm {
		rec, already, err := MarkFeedback(a.ReviewID, a.Kind, via, a.Camera)
		if err != nil {
			return ActionResult{}, err
		}
		res.Feedback = rec.Verdict
		res.State = rec.Verdict
		res.Already = already
		if res.Camera == "" {
			res.Camera = rec.Camera
		}
		return res, nil
	}

	switch a.Kind {
	case ActionAck:
		if a.ReviewID == "" {
			return ActionResult{}, fmt.Errorf("ack requires a review id")
		}
		actionsMu.Lock()
		_, already := ackByReview[a.ReviewID]
		if !already {
			ackByReview[a.ReviewID] = ackRecord{At: now, Via: via, Camera: a.Camera}
			persistAcksLocked()
		}
		actionsMu.Unlock()
		res.Acked = true
		res.State = "acked"
		res.Already = already
		if !already {
			// Ack also stops any Critical re-reminder chain.
			cancelReremind(a.ReviewID)
			// Ack wins over a pending hold: cancel it and record the
			// suppression instead of letting it release later.
			if h := claimHeld(a.ReviewID); h != nil {
				recordAckedHeldDrop(h)
			}
			markAckedInLedger(a.ReviewID, now, via)
			// Sync the copies that support in-place updates. Best
			// effort and synchronous: the callback answer then means
			// the sync was attempted, and tests stay deterministic.
			syncBarkAck(a)
			syncNtfyAck(a)
		}
	case ActionSnooze, ActionSilence, ActionSilenceMorning:
		if a.Camera == "" {
			return ActionResult{}, fmt.Errorf("%s requires a camera", a.Kind)
		}
		var until time.Time
		switch a.Kind {
		case ActionSnooze:
			until = now.Add(30 * time.Minute)
		case ActionSilence:
			until = now.Add(time.Hour)
		case ActionSilenceMorning:
			until = muteUntilMorning(now)
		}
		if err := MuteCameraUntil(a.Camera, until); err != nil {
			return ActionResult{}, err
		}
		// Silencing a camera also stops its re-reminder chains.
		cancelReremindsForCamera(a.Camera)
		res.MutedUntil = &until
		res.State = "muted_camera"
	case ActionSilenceAll:
		until := now.Add(time.Hour)
		MuteGlobalUntil(until)
		cancelReremindsForCamera("")
		res.MutedUntil = &until
		res.State = "muted_global"
	case ActionRestore:
		if a.Camera != "" {
			UnmuteCamera(a.Camera)
			res.State = "restored_camera"
		} else {
			UnmuteGlobal()
			res.State = "restored_global"
		}
	}

	recordActionEntry(a, via, res)
	log.Info().Str("action", a.Kind).Str("via", via).
		Str("camera", a.Camera).Str("review_id", a.ReviewID).
		Msg("Notification action applied")
	return res, nil
}

// recordAckedHeldDrop records a hold cancelled by an ack.
func recordAckedHeldDrop(h *heldAlert) {
	if len(h.Events) == 0 {
		return
	}
	names := []string{}
	seen := map[string]bool{}
	for _, k := range h.Senders {
		if !seen[k.Name] {
			seen[k.Name] = true
			names = append(names, k.Name)
		}
	}
	entry := heldEntry(h.Events[0], names, "dropped")
	entry.ParentID = h.LedgerID
	entry.Decision = DecisionSuppressed
	entry.ReasonCode = ReasonAckedSuppressed
	entry.Result = resultForDecision(DecisionSuppressed, ReasonAckedSuppressed)
	entry.Detail = "已确认，等待中的通知已取消"
	entry.DetailCode = "ack_cancelled"
	entry.DetailArgs = nil
	entry.Gates = []GateOutcome{{Gate: "ack", Outcome: GateDrop, Detail: ReasonAckedSuppressed}}
	prependHistory(entry)
}

// recordActionEntry appends the kind=action ledger entry for one tap.
func recordActionEntry(a Action, via string, res ActionResult) {
	entry := HistoryEntry{
		Time:       actionNowFunc(),
		ReviewID:   a.ReviewID,
		Camera:     a.Camera,
		Kind:       KindAction,
		Decision:   DecisionSent,
		OK:         true,
		Result:     ResultSent,
		Detail:     a.Kind + " via " + via,
		DetailCode: "action",
		DetailArgs: map[string]string{"action": a.Kind, "via": via},
		ReasonArgs: map[string]string{
			"action": a.Kind,
			"via":    via,
			"state":  res.State,
		},
		ParentID: latestEntryID(a.ReviewID, KindAlert, KindGenAIUpdate, KindHeld),
	}
	if res.MutedUntil != nil {
		entry.ReasonArgs["muted_until"] = res.MutedUntil.Format(time.RFC3339)
	}
	if a.Kind == ActionAck {
		at := actionNowFunc()
		entry.Acked = true
		entry.AckedAt = &at
		entry.AckedVia = via
	}
	prependHistory(entry)
}

// markAckedInLedger writes the ack state back onto the newest alert /
// GenAI-update / held entry for the review (the WS-A placeholder
// fields), appending an updated line with the same entry id so the
// loader keeps the acked version. Entries recorded after the ack pick
// the state up in recordDispatch instead.
func markAckedInLedger(reviewID string, at time.Time, via string) {
	historyMu.Lock()
	defer historyMu.Unlock()
	// Prefer the alert itself; a held entry is the fallback (the ack
	// may have cancelled the hold before any alert entry landed).
	for _, kinds := range [][]string{
		{KindAlert, KindGenAIUpdate, KindEscalation},
		{KindHeld},
	} {
		for i, e := range historyEntries {
			if e.ReviewID != reviewID {
				continue
			}
			match := false
			for _, k := range kinds {
				if KindOf(e) == k {
					match = true
				}
			}
			if !match {
				continue
			}
			if e.Acked {
				return
			}
			e.Acked = true
			e.AckedAt = &at
			e.AckedVia = via
			historyEntries[i] = e
			appendHistoryLocked(e)
			return
		}
	}
}

// stampAckOnEntry fills the ack fields of an entry about to be
// recorded when its review was acked before the entry landed (ack
// raced the delivery recording).
func stampAckOnEntry(entry *HistoryEntry) {
	if entry.ReviewID == "" || entry.Acked {
		return
	}
	if rec, ok := ackInfo(entry.ReviewID); ok {
		at := rec.At
		entry.Acked = true
		entry.AckedAt = &at
		entry.AckedVia = rec.Via
	}
}

// actionLabel is the button text for one action kind. Notification
// button text is Chinese today (the Telegram keyboard always was);
// the console settings around it are bilingual.
func actionLabel(kind string) string {
	switch kind {
	case ActionAck:
		return "✓ 确认"
	case ActionSnooze:
		return "稍后 30 分钟"
	case ActionSilence:
		return "静默 1 小时"
	case ActionSilenceMorning:
		return "静默到明早"
	case ActionSilenceAll:
		return "全部静默 1 小时"
	case ActionRestore:
		return "恢复通知"
	case ActionUseful:
		return "有用"
	case ActionFalseAlarm:
		return "误报"
	}
	return kind
}
