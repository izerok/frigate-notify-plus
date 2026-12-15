package notifier

// New signals + Frigate profile state (v0.4.0 WS-D).
//
// D1: the retained {prefix}/profile/state topic feeds the profile
// store below; the console card and scene bindings read it, and a
// change after the first sighting lands in the ledger as kind=system
// (the first retained value after connect is not a change we
// witnessed, so it is not recorded — a restart must not mint a fake
// "profile changed" entry). Switching itself is an MQTT publish from
// the events package; NoteProfilePublished remembers what we asked
// for so the state echo can be attributed to this console/scene
// versus an external actor (Home Assistant, Frigate UI, …).
//
// D2/D3: state-classification and audio rules. Both default to no
// rules = no notifications and no ledger entries; classification
// states are still tracked in memory so the console can show the
// current state (or "unknown" before the first change — the topic is
// not retained, so unknown is the honest answer). A matched rule
// goes through the instant-notification funnel: global switch,
// camera switch, instant switch, global/camera mute, hourly cap,
// then the rule targets (empty = every enabled provider).
//
// D4: classification/face/lpr tracked-object updates are written
// back onto the ledger entry for the event (Signals), and when the
// recognised value matches a routing rule's sublabels a fresh
// kind=signal alert is sent to that rule's targets, at most once per
// (event, rule) — the classification usually lands after the initial
// alert, which could not match a sublabel rule yet.
//
// Transcription (D3 stretch): lines are captured only while some
// GenAI schedule opts in with include_transcription, kept in a small
// in-memory ring, never pushed and never written to the ledger.

import (
	"fmt"
	"slices"
	"sort"
	"strings"
	"sync"
	"time"

	"github.com/rs/zerolog/log"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/controls"
	"github.com/izerok/frigate-notify-plus/models"
)

// ---------- D1: Frigate profile state ----------

var (
	profileMu        sync.Mutex
	profileActive    string
	profileKnown     bool
	profileUpdatedAt time.Time
	// Last value this process published to profile/set, for source
	// attribution of the state echo.
	profilePublished   string
	profilePublishedAt time.Time
	profileNowFn       = time.Now // test seam
)

// ProfileActive reports the active Frigate profile ("none" when no
// profile is active) and whether any state has been seen yet.
func ProfileActive() (string, bool) {
	profileMu.Lock()
	defer profileMu.Unlock()
	return profileActive, profileKnown
}

// ProfileState is the profile store snapshot for the API.
type ProfileState struct {
	Active    string
	Known     bool
	UpdatedAt time.Time
}

// GetProfileState returns the current profile snapshot.
func GetProfileState() ProfileState {
	profileMu.Lock()
	defer profileMu.Unlock()
	return ProfileState{Active: profileActive, Known: profileKnown, UpdatedAt: profileUpdatedAt}
}

// NoteProfilePublished remembers a profile/set publish from this
// process so the following state change is attributed locally.
func NoteProfilePublished(name string) {
	profileMu.Lock()
	profilePublished = name
	profilePublishedAt = profileNowFn()
	profileMu.Unlock()
}

// RecordProfileState consumes one {prefix}/profile/state payload.
// The first sighting only seeds the store; a later change is
// recorded in the ledger as kind=system with its source.
func RecordProfileState(name string) {
	name = strings.TrimSpace(name)
	if name == "" {
		return
	}
	now := profileNowFn()
	profileMu.Lock()
	first := !profileKnown
	prev := profileActive
	profileActive = name
	profileKnown = true
	profileUpdatedAt = now
	source := "external"
	if profilePublished == name && now.Sub(profilePublishedAt) < 2*time.Minute {
		source = "local"
	}
	profileMu.Unlock()
	if first || prev == name {
		return
	}
	log.Info().Str("profile", name).Str("previous", prev).Str("source", source).
		Msg("Frigate profile changed")
	entry := HistoryEntry{
		Time:     now,
		Camera:   "全部相机",
		Kind:     KindSystem,
		Decision: DecisionSent,
		OK:       true,
		Result:   ResultSent,
		Detail:   fmt.Sprintf("Frigate profile: %s → %s（%s）", profileLabel(prev), profileLabel(name), profileSourceLabel(source)),
		ReasonArgs: map[string]string{
			"profile":          name,
			"previous_profile": prev,
			"source":           source,
		},
		Gates: []GateOutcome{{Gate: "profile", Outcome: GatePass, Detail: prev + " -> " + name}},
	}
	prependHistory(entry)
}

func profileLabel(name string) string {
	if name == "" || name == "none" {
		return "无（none）"
	}
	return name
}

func profileSourceLabel(source string) string {
	if source == "local" {
		return "本机切换"
	}
	return "外部切换"
}

// ValidProfileName reports whether name may be published to
// profile/set: a plain profile name or "none", no topic wildcards or
// separators (a slash would silently address a different topic).
func ValidProfileName(name string) bool {
	if name == "" || len(name) > 128 {
		return false
	}
	return !strings.ContainsAny(name, "/+#\x00")
}

// ---------- D2/D3: classification + audio signal rules ----------

// ClassificationState is one tracked state-classification value.
type ClassificationState struct {
	Camera string    `json:"camera"`
	Model  string    `json:"model"`
	State  string    `json:"state"`
	At     time.Time `json:"at"`
}

var (
	signalMu       sync.Mutex
	classStates    = map[string]ClassificationState{}
	audioOn        = map[string]bool{}
	signalLastSent = map[string]time.Time{}
	signalNowFn    = time.Now // test seam
)

// ClassificationStates returns every tracked classification state,
// sorted by camera/model. A model that has not changed since connect
// is absent — the console shows it as unknown rather than guessing.
func ClassificationStates() []ClassificationState {
	signalMu.Lock()
	defer signalMu.Unlock()
	out := make([]ClassificationState, 0, len(classStates))
	for _, st := range classStates {
		out = append(out, st)
	}
	sort.Slice(out, func(i, j int) bool {
		if out[i].Camera != out[j].Camera {
			return out[i].Camera < out[j].Camera
		}
		return out[i].Model < out[j].Model
	})
	return out
}

// claimSignalCooldown reports whether key may fire now under a
// cooldown, recording the firing when it may.
func claimSignalCooldown(key string, cooldownSeconds int) bool {
	if cooldownSeconds <= 0 {
		return true
	}
	now := signalNowFn()
	signalMu.Lock()
	defer signalMu.Unlock()
	if last, ok := signalLastSent[key]; ok && now.Sub(last) < time.Duration(cooldownSeconds)*time.Second {
		return false
	}
	signalLastSent[key] = now
	// Bound the map: entries older than a day cannot block anything
	// (cooldowns are capped at 86400s by validation).
	for k, at := range signalLastSent {
		if now.Sub(at) > 24*time.Hour {
			delete(signalLastSent, k)
		}
	}
	return true
}

// HandleClassificationState consumes one
// {prefix}/<camera>/classification/<model> payload (plain-text state,
// published on change only). Unconfigured models only update the
// in-memory table: no ledger entry, no notification.
func HandleClassificationState(camera, model, state string) {
	state = strings.TrimSpace(state)
	if camera == "" || model == "" || state == "" {
		return
	}
	key := camera + "\x00" + model
	signalMu.Lock()
	prev, seen := classStates[key]
	classStates[key] = ClassificationState{Camera: camera, Model: model, State: state, At: signalNowFn()}
	signalMu.Unlock()
	if seen && prev.State == state {
		return // not an edge (defensive: Frigate publishes on change)
	}
	for i, rule := range config.ConfigData.Alerts.Signals.Classification {
		if rule.Model != model || (rule.Camera != "" && rule.Camera != camera) {
			continue
		}
		if len(rule.States) > 0 && !slices.Contains(rule.States, state) {
			continue
		}
		title := fmt.Sprintf("%s %s 变为 %s", camera, model, state)
		args := map[string]string{
			"signal": "classification", "camera": camera, "model": model, "state": state,
		}
		if seen {
			args["previous_state"] = prev.State
		}
		if !claimSignalCooldown(fmt.Sprintf("classification|%d|%s|%s", i, camera, model), rule.CooldownOrDefault()) {
			recordSignalSuppressed(camera, title, ReasonSignalCooldown, args)
			continue
		}
		dispatchSignal(camera, title, title, rule.Targets, args, "")
	}
}

// HandleAudioSignal consumes one {prefix}/<camera>/audio/<type>
// payload. Only the OFF→ON edge notifies; the level repeats while ON
// are dropped here, and the per-rule cooldown bounds re-triggers.
func HandleAudioSignal(camera, audioType string, on bool) {
	if camera == "" || audioType == "" {
		return
	}
	key := camera + "\x00" + audioType
	signalMu.Lock()
	was := audioOn[key]
	audioOn[key] = on
	signalMu.Unlock()
	if !on || was {
		return
	}
	for i, rule := range config.ConfigData.Alerts.Signals.Audio {
		if rule.Camera != "" && rule.Camera != camera {
			continue
		}
		if len(rule.Types) > 0 && !slices.Contains(rule.Types, audioType) {
			continue
		}
		title := fmt.Sprintf("%s 检测到音频事件 %s", camera, audioType)
		args := map[string]string{
			"signal": "audio", "camera": camera, "audio_type": audioType,
		}
		if !claimSignalCooldown(fmt.Sprintf("audio|%d|%s|%s", i, camera, audioType), rule.CooldownOrDefault()) {
			recordSignalSuppressed(camera, title, ReasonSignalCooldown, args)
			continue
		}
		dispatchSignal(camera, title, title, rule.Targets, args, "")
	}
}

// signalEvent builds the synthetic event carrying a signal through
// the notification templates (title/summary slots, like summaries).
func signalEvent(camera, title, body string) models.Event {
	var event models.Event
	event.Camera = camera
	event.Extra.CameraName = camera
	event.Extra.GenAITitle = title
	event.Extra.GenAISummary = body
	event.Extra.FormattedTime = signalNowFn().Format("2006-01-02 15:04:05")
	if config.ConfigData.Alerts.General.TimeFormat != "" {
		event.Extra.FormattedTime = signalNowFn().Format(config.ConfigData.Alerts.General.TimeFormat)
	}
	event.Extra.LocalURL = config.ConfigData.Frigate.Server
	event.Extra.PublicURL = config.ConfigData.Frigate.PublicURL
	event.Extra.FrigateMajorVersion = config.Internal.FrigateVersion
	return event
}

// recordSignalSuppressed records a matched-but-gated signal.
func recordSignalSuppressed(camera, title, reason string, args map[string]string) {
	event := signalEvent(camera, title, title)
	entry := baseEntry(event)
	entry.Kind = KindSignal
	entry.GenAITitle = title
	entry.TitleCode = "signal"
	entry.TitleArgs = args
	recordSuppressedEntry(entry, reason, args, title)
}

// dispatchSignal sends one signal through the instant funnel and
// records the outcome as kind=signal. parentID links a D4 follow-up
// to the original alert entry.
func dispatchSignal(camera, title, body string, targets []models.RoutingTarget, args map[string]string, parentID string) []string {
	event := signalEvent(camera, title, body)
	drop := func(reason, detail string, extra map[string]string) []string {
		entry := baseEntry(event)
		entry.Kind = KindSignal
		entry.GenAITitle = title
		entry.TitleCode = "signal"
		entry.TitleArgs = args
		entry.ParentID = parentID
		recordSuppressedEntry(entry, reason, mergeArgs(args, extra), detail)
		return nil
	}
	if !controls.GlobalEnabled() {
		return drop(ReasonGlobalSwitchOff, title+" · 全局通知已关闭", nil)
	}
	if camera != "" && !controls.CameraEnabled(camera) {
		return drop(ReasonCameraSwitchOff, title+" · 相机通知已关闭", nil)
	}
	if !controls.InstantEnabled() {
		return drop(ReasonInstantSwitchOff, title+" · 即时通知已关闭", nil)
	}
	if muted, until := GlobalMuted(); muted {
		return drop(ReasonMutedGlobal, title+" · 全部静默至 "+until.Format("15:04"),
			map[string]string{"muted_until": until.Format(time.RFC3339)})
	}
	if camera != "" {
		if muted, until := IsMuted(camera); muted {
			return drop(ReasonMutedCamera, title+" · 相机静默至 "+until.Format("15:04"),
				map[string]string{"muted_until": until.Format(time.RFC3339)})
		}
	}
	senders := allAlertSenders()
	if len(targets) > 0 {
		wanted := make(map[notifMeta]bool)
		for _, target := range targets {
			wanted[notifMeta{name: target.Provider, index: models.DerefInt(target.Index, -1)}] = true
		}
		var kept []alertSender
		for _, sender := range senders {
			if wanted[notifMeta{name: sender.name, index: sender.index}] ||
				wanted[notifMeta{name: sender.name, index: -1}] {
				kept = append(kept, sender)
			}
		}
		senders = kept
	}
	if len(senders) == 0 {
		return drop(ReasonNoEligibleProvider, title+" · 没有可用渠道", nil)
	}
	if !hourlyCap.allow(config.ConfigData.Alerts.General.MaxNotificationsPerHour) {
		return drop(ReasonHourlyCap, title+" · 已达每小时上限", nil)
	}
	config.Internal.Status.LastNotification = signalNowFn()
	names := senderNames(senders)
	results := deliverToSenders(senders, event, nil)
	entry := baseEntry(event)
	entry.Kind = KindSignal
	entry.GenAITitle = title
	entry.TitleCode = "signal"
	entry.TitleArgs = args
	entry.DetailCode = "signal"
	entry.DetailArgs = mergeArgs(args, map[string]string{"providers": strings.Join(names, ",")})
	entry.ParentID = parentID
	entry.ReasonArgs = args
	entry.Detail = strings.Join(names, ", ") + " · " + title
	entry.Gates = []GateOutcome{{Gate: "delivery", Outcome: deliveryGateOutcome(results), Detail: deliveryDetail(results)}}
	recordDispatch(entry, results)
	return names
}

// ---------- D4: tracked-object classification/face/lpr ----------

var (
	signalFollowupMu   sync.Mutex
	signalFollowupSeen = map[string]time.Time{}
)

const signalFollowupTTL = 24 * time.Hour

// claimSignalFollowup records one (event, rule) follow-up and
// reports whether this is the first.
func claimSignalFollowup(eventID string, ruleIndex int) bool {
	now := signalNowFn()
	key := fmt.Sprintf("%s\x00%d", eventID, ruleIndex)
	signalFollowupMu.Lock()
	defer signalFollowupMu.Unlock()
	for k, at := range signalFollowupSeen {
		if now.Sub(at) > signalFollowupTTL {
			delete(signalFollowupSeen, k)
		}
	}
	if _, seen := signalFollowupSeen[key]; seen {
		return false
	}
	signalFollowupSeen[key] = now
	return true
}

// writeBackSignalNote attaches the note to the newest ledger entry
// for the event and returns that entry's id ("" when none is
// retained). An identical note is not duplicated.
func writeBackSignalNote(eventID string, note SignalNote) string {
	historyMu.Lock()
	defer historyMu.Unlock()
	for i, e := range historyEntries {
		if e.EventID != eventID {
			continue
		}
		for _, existing := range e.Signals {
			if existing.Type == note.Type && existing.Value == note.Value && existing.Model == note.Model {
				return e.ID
			}
		}
		e.Signals = append(e.Signals, note)
		historyEntries[i] = e
		appendHistoryLocked(e)
		return e.ID
	}
	return ""
}

// HandleTrackedObjectSignal consumes a classification/face/lpr
// tracked-object update: write the result back onto the event's
// ledger entry, and when the recognised value matches a routing
// rule's sublabels, send one follow-up to that rule's targets.
// Unmatched updates only write back — no new ledger entry, no
// notification (the pre-0.4.0 behaviour was to drop them entirely).
func HandleTrackedObjectSignal(update models.MQTTTrackedObjectUpdate) {
	if update.ID == "" {
		return
	}
	value := update.SignalValue()
	if value == "" {
		return
	}
	note := SignalNote{
		Type:  update.Type,
		Model: update.Model,
		Value: value,
		Score: update.Score,
		At:    signalNowFn(),
	}
	parentID := writeBackSignalNote(update.ID, note)
	log.Debug().Str("event_id", update.ID).Str("camera", update.Camera).
		Str("type", update.Type).Str("value", value).
		Msg("Tracked object signal written back")

	probe := models.Event{
		ID: update.ID, Camera: update.Camera,
		Label: update.Label, SubLabel: value,
	}
	for i, rule := range config.ConfigData.Alerts.Routing.Rules {
		if len(rule.Sublabels) == 0 || !slices.Contains(rule.Sublabels, value) {
			continue
		}
		if !ruleMatches(rule, []models.Event{probe}) {
			continue
		}
		if !claimSignalFollowup(update.ID, i) {
			continue
		}
		title := signalFollowupTitle(update, value)
		args := map[string]string{
			"signal": update.Type, "camera": update.Camera,
			"value": value, "rule": rule.Name,
		}
		if update.Model != "" {
			args["model"] = update.Model
		}
		dispatchSignal(update.Camera, title, title, rule.Targets, args, parentID)
	}
}

func signalFollowupTitle(update models.MQTTTrackedObjectUpdate, value string) string {
	switch update.Type {
	case "face":
		return fmt.Sprintf("%s 识别到 %s", update.Camera, value)
	case "lpr":
		return fmt.Sprintf("%s 识别到车牌 %s", update.Camera, value)
	default:
		return fmt.Sprintf("%s 分类为 %s", update.Camera, value)
	}
}

// ---------- Transcription capture (D3 stretch, default off) ----------

type transcriptionLine struct {
	At     time.Time
	Camera string
	Text   string
}

const transcriptionRingMax = 500

var (
	transcriptionMu    sync.Mutex
	transcriptionLines []transcriptionLine
)

// TranscriptionCaptureEnabled reports whether any GenAI schedule
// opted into transcription lines. Capture is off otherwise, so raw
// speech is not retained in memory for a feature nobody enabled.
func TranscriptionCaptureEnabled() bool {
	for _, s := range config.ConfigData.Alerts.General.GenAI.Schedules {
		if models.DerefBool(s.IncludeTranscription, false) {
			return true
		}
	}
	return false
}

// RecordTranscription captures one transcription line when capture
// is enabled; otherwise it is dropped on the floor.
func RecordTranscription(camera, text string) {
	text = strings.TrimSpace(text)
	if camera == "" || text == "" || !TranscriptionCaptureEnabled() {
		return
	}
	transcriptionMu.Lock()
	transcriptionLines = append(transcriptionLines,
		transcriptionLine{At: signalNowFn(), Camera: camera, Text: text})
	if len(transcriptionLines) > transcriptionRingMax {
		transcriptionLines = transcriptionLines[len(transcriptionLines)-transcriptionRingMax:]
	}
	transcriptionMu.Unlock()
}

// transcriptionPromptBlock renders captured lines inside [start,end]
// for a digest prompt, capped so a talkative window cannot crowd out
// the event list. Empty when nothing was captured.
func transcriptionPromptBlock(start, end time.Time) string {
	transcriptionMu.Lock()
	defer transcriptionMu.Unlock()
	var lines []string
	for _, l := range transcriptionLines {
		if l.At.Before(start) || l.At.After(end) {
			continue
		}
		lines = append(lines, fmt.Sprintf("%s %s: %s", l.At.Format("15:04"), l.Camera, l.Text))
	}
	if len(lines) == 0 {
		return ""
	}
	const maxLines = 50
	if len(lines) > maxLines {
		lines = lines[len(lines)-maxLines:]
	}
	return "音频转写（原始语音文本，仅供摘要参考）：\n" + strings.Join(lines, "\n")
}
