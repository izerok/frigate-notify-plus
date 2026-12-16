package notifier

import (
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"time"

	"github.com/rs/zerolog/log"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/controls"
	"github.com/izerok/frigate-notify-plus/models"
	"github.com/izerok/frigate-notify-plus/util"
)

// Disconnect alerts (v0.2.0 WS-B B3): a background monitor watches three
// signal sources and sends one system alert per sustained outage plus one
// on recovery:
//
//   - Frigate API: probed with GET {server}/api/version every tick. The
//     probe also keeps Status.Frigate.API (the dashboard health tile)
//     current even when no events are flowing.
//   - MQTT broker: the client's own connection state
//     (Status.Frigate.MQTT, maintained by the connect/lost handlers).
//     Only monitored when MQTT is enabled in config. Note the alert
//     itself does not travel over MQTT, so a broker outage is still
//     reportable through the other channels.
//   - Cameras: camera_fps == 0 in GET {server}/api/stats means Frigate
//     is receiving no frames from that camera. Only evaluated while the
//     API probe succeeds — during a Frigate outage camera state is
//     unknown and must not double-alert.
//
// Debounce: an outage must persist for the configured threshold before
// alerting; a blip that recovers sooner never alerts, and after a
// recovery the next outage must again persist for the full threshold,
// so flapping cannot spam. A startup grace window keeps the initial
// connect sequence from counting as an outage.
//
// Delivery: system alerts respect the global switch only. Camera,
// instant/scheduled and channel switches do not gate them (a camera
// being muted must not hide that it died), and they bypass the hourly
// cap — they are rare and debounced by design. Outcomes are recorded in
// history with the usual result classification.

const (
	disconnectTick        = 30 * time.Second
	disconnectStartupWait = 90 * time.Second
)

// disconnectSource identifies one monitored connection.
type disconnectSource struct {
	key   string // state-machine key, e.g. "frigate", "mqtt", "camera:front_door"
	label string // human label for the alert text
}

// disconnectState is the per-source outage state machine.
type disconnectState struct {
	downSince  time.Time // first observed down (zero = currently up)
	alerted    bool      // outage alert already sent for this outage
	lastRemind time.Time // last outage alert / long-outage reminder
}

// persistedDisconnectState is the on-disk form (disconnect_state.json
// in the data directory), so an outage that spans a restart still
// sends its recovery — and does not re-alert from scratch.
type persistedDisconnectState struct {
	DownSince  time.Time `json:"down_since,omitempty"`
	Alerted    bool      `json:"alerted,omitempty"`
	LastRemind time.Time `json:"last_remind,omitempty"`
}

// observe folds one health observation into the state machine and
// reports whether an outage alert, a recovery alert, or a
// long-outage reminder should be sent now. graceUntil clamps the
// outage start so downtime observed during the startup grace window
// does not count toward the threshold; it also holds back firings
// for state restored from disk until the grace window passes, so a
// restart mid-outage neither re-alerts instantly (the initial
// connect sequence looks like an outage) nor loses the recovery.
// With alertsOn false the machine only tracks (the sentinel): it
// never marks an outage alerted, so enabling alerts mid-outage
// still sends the alert instead of finding it already consumed.
func (s *disconnectState) observe(ok bool, now time.Time, threshold, reminder time.Duration, graceUntil time.Time, alertsOn bool) (alert, recovered, remind bool) {
	if ok {
		if s.alerted && now.Before(graceUntil) {
			return false, false, false
		}
		recovered = s.alerted
		s.downSince = time.Time{}
		s.alerted = false
		s.lastRemind = time.Time{}
		return false, recovered, false
	}
	if s.downSince.IsZero() {
		s.downSince = now
		if s.downSince.Before(graceUntil) {
			s.downSince = graceUntil
		}
	}
	if !alertsOn || now.Before(graceUntil) {
		return false, false, false
	}
	if !s.alerted && !now.Before(s.downSince.Add(threshold)) {
		s.alerted = true
		s.lastRemind = now
		return true, false, false
	}
	if s.alerted && reminder > 0 && !s.lastRemind.IsZero() &&
		!now.Before(s.lastRemind.Add(reminder)) {
		s.lastRemind = now
		return false, false, true
	}
	return false, false, false
}

type disconnectObservation struct {
	src disconnectSource
	ok  bool
}

var (
	disconnectMu        sync.Mutex
	disconnectStates    = map[string]*disconnectState{}
	disconnectStart     time.Time
	disconnectStateFile string
	disconnectPersisted string // last serialized state, to skip no-op writes
)

// SetDisconnectStateFile enables outage-state persistence and
// restores any state a previous run left behind. Call once at
// startup next to the other data files. The file is only written
// while disconnect alerts are enabled, so the default-off install
// gains no new file; loading a stale file after alerts were turned
// off is harmless because the sentinel tracks state either way and
// firings stay gated by the toggle.
func SetDisconnectStateFile(path string) {
	disconnectMu.Lock()
	defer disconnectMu.Unlock()
	disconnectStateFile = path
	if path == "" {
		return
	}
	data, err := os.ReadFile(path)
	if err != nil {
		if !os.IsNotExist(err) {
			log.Warn().Err(err).Str("file", path).Msg("Cannot read disconnect state file, starting fresh")
		}
		return
	}
	var stored map[string]persistedDisconnectState
	if err := json.Unmarshal(data, &stored); err != nil {
		log.Warn().Err(err).Str("file", path).Msg("Cannot parse disconnect state file, starting fresh")
		return
	}
	for key, ps := range stored {
		if _, exists := disconnectStates[key]; !exists {
			disconnectStates[key] = &disconnectState{
				downSince: ps.DownSince, alerted: ps.Alerted, lastRemind: ps.LastRemind,
			}
		}
	}
	if len(stored) > 0 {
		log.Info().Int("sources", len(stored)).Msg("Restored disconnect outage state")
	}
	disconnectPersisted = string(data)
}

// persistDisconnectStatesLocked writes the state file when it
// changed. Callers hold disconnectMu.
func persistDisconnectStatesLocked() {
	if disconnectStateFile == "" {
		return
	}
	stored := make(map[string]persistedDisconnectState, len(disconnectStates))
	for key, st := range disconnectStates {
		if st.downSince.IsZero() && !st.alerted {
			continue
		}
		stored[key] = persistedDisconnectState{
			DownSince: st.downSince, Alerted: st.alerted, LastRemind: st.lastRemind,
		}
	}
	data, err := json.Marshal(stored)
	if err != nil {
		log.Warn().Err(err).Msg("Cannot encode disconnect state")
		return
	}
	if string(data) == disconnectPersisted {
		return
	}
	tmp := disconnectStateFile + ".tmp"
	if err := os.MkdirAll(filepath.Dir(disconnectStateFile), 0o755); err != nil {
		log.Warn().Err(err).Msg("Cannot create disconnect state directory")
		return
	}
	if err := os.WriteFile(tmp, data, 0o644); err != nil {
		log.Warn().Err(err).Msg("Cannot write disconnect state")
		return
	}
	if err := os.Rename(tmp, disconnectStateFile); err != nil {
		log.Warn().Err(err).Msg("Cannot replace disconnect state")
		return
	}
	disconnectPersisted = string(data)
}

// StartDisconnectMonitor starts the background disconnect monitor. It
// reads the live config on every tick, so enabling/disabling or retuning
// in the console takes effect without a restart (same pattern as the
// GenAI scheduler and camera reconciler). Runs for the process lifetime.
func StartDisconnectMonitor() {
	disconnectMu.Lock()
	disconnectStart = time.Now()
	disconnectMu.Unlock()
	go func() {
		ticker := time.NewTicker(disconnectTick)
		for range ticker.C {
			disconnectTickOnce(time.Now())
		}
	}()
}

// disconnectTickOnce runs one monitor pass: probe, observe, dispatch.
func disconnectTickOnce(now time.Time) {
	cfg := config.ConfigData.Alerts.General.DisconnectAlerts
	// The sentinel observes even when disconnect alerts are off, so the
	// console status bar can show a silent outage (and since when)
	// without forcing the user to enable alerting first. Only the
	// dispatch below is gated by the toggle.
	alertsOn := models.DerefBool(cfg.Enabled, false)
	threshold := time.Duration(models.DerefInt(cfg.ThresholdMinutes, 5)) * time.Minute
	reminder := time.Duration(models.DerefInt(cfg.ReminderMinutes, 0)) * time.Minute
	disconnectMu.Lock()
	graceUntil := disconnectStart.Add(disconnectStartupWait)
	disconnectMu.Unlock()

	server := strings.TrimSuffix(strings.TrimSpace(config.ConfigData.Frigate.Server), "/")
	apiOK, cameras := probeFrigate(server)
	if server != "" {
		if apiOK {
			config.Internal.Status.Frigate.API = "ok"
		} else {
			config.Internal.Status.Frigate.API = "unreachable"
		}
	}

	var observations []disconnectObservation
	if models.DerefBool(cfg.Frigate, true) && server != "" {
		observations = append(observations, disconnectObservation{disconnectSource{"frigate", "Frigate"}, apiOK})
	}
	if models.DerefBool(cfg.MQTT, true) && config.ConfigData.Frigate.MQTT.Enabled {
		observations = append(observations, disconnectObservation{
			disconnectSource{"mqtt", "MQTT"},
			config.Internal.Status.Frigate.MQTT == "ok",
		})
	}
	if models.DerefBool(cfg.Cameras, true) && apiOK {
		for name, fps := range cameras {
			observations = append(observations, disconnectObservation{
				disconnectSource{"camera:" + name, name},
				fps > 0,
			})
		}
	}

	disconnectMu.Lock()
	seen := map[string]bool{}
	type firing struct {
		src       disconnectSource
		recovered bool
		remind    bool
		downFor   time.Duration
	}
	var firings []firing
	for _, ob := range observations {
		seen[ob.src.key] = true
		st := disconnectStates[ob.src.key]
		if st == nil {
			st = &disconnectState{}
			disconnectStates[ob.src.key] = st
		}
		downSince := st.downSince
		alert, recovered, remind := st.observe(ob.ok, now, threshold, reminder, graceUntil, alertsOn)
		switch {
		case alert:
			firings = append(firings, firing{src: ob.src, downFor: now.Sub(st.downSince)})
		case recovered:
			firings = append(firings, firing{src: ob.src, recovered: true, downFor: now.Sub(downSince)})
		case remind:
			firings = append(firings, firing{src: ob.src, remind: true, downFor: now.Sub(st.downSince)})
		}
	}
	// Sources no longer observed (camera removed from Frigate, source
	// toggled off) drop their state silently — no recovery alert for a
	// camera that no longer exists.
	for key := range disconnectStates {
		if !seen[key] {
			delete(disconnectStates, key)
		}
	}
	if alertsOn {
		persistDisconnectStatesLocked()
	}
	disconnectMu.Unlock()

	publishSentinel(observations)
	if !alertsOn {
		return
	}
	for _, f := range firings {
		dispatchDisconnectAlert(f.src, f.recovered, f.remind, f.downFor, cfg.Targets)
	}
}

// frigateStats is the subset of Frigate's /api/stats the monitor needs.
type frigateStats struct {
	Cameras map[string]struct {
		CameraFPS float64 `json:"camera_fps"`
	} `json:"cameras"`
}

// probeFrigate checks Frigate reachability and, when reachable, reads
// per-camera frame rates. A stats failure alone does not mark the API
// down (version answered), it just yields no camera observations.
func probeFrigate(server string) (apiOK bool, cameras map[string]float64) {
	if server == "" {
		return false, nil
	}
	insecure := config.ConfigData.Frigate.Insecure
	headers := config.ConfigData.Frigate.Headers
	if _, err := util.HTTPGet(server+"/api/version", insecure, "", headers...); err != nil {
		return false, nil
	}
	body, err := util.HTTPGet(server+"/api/stats", insecure, "", headers...)
	if err != nil {
		return true, nil
	}
	var stats frigateStats
	if err := json.Unmarshal(body, &stats); err != nil {
		return true, nil
	}
	cameras = make(map[string]float64, len(stats.Cameras))
	for name, c := range stats.Cameras {
		cameras[name] = c.CameraFPS
	}
	return true, cameras
}

// dispatchDisconnectAlert sends one outage/recovery system alert to the
// chosen targets (all enabled profiles when empty), respecting the
// global switch only, and records the outcome in history.
func dispatchDisconnectAlert(src disconnectSource, recovered, remind bool, downFor time.Duration, targets []models.RoutingTarget) []string {
	lang := notifyLang()
	// Display name in the notification language; the legacy Chinese
	// label is kept for the stored detail text.
	name := src.label
	legacyName := src.label
	if strings.HasPrefix(src.key, "camera:") {
		name = pick(lang, "相机 ", "Camera ") + src.label
		legacyName = "相机 " + src.label
	}
	var title, body, label string
	minutes := int(downFor.Round(time.Minute) / time.Minute)
	if recovered {
		title = "✅ " + name + pick(lang, " 已恢复", " recovered")
		body = fmt.Sprintf(pick(lang, "%s 连接已恢复（中断约 %d 分钟）。", "%s connection recovered (down for about %d minutes)."), name, minutes)
		label = "系统告警 · " + legacyName + " 已恢复"
	} else if remind {
		title = "⚠️ " + name + pick(lang, " 仍断联", " still disconnected")
		body = fmt.Sprintf(pick(lang, "%s 已持续断开约 %d 分钟，仍未恢复，请检查。", "%s has been disconnected for about %d minutes and is still down."), name, minutes)
		label = "系统告警 · " + legacyName + " 仍断联"
	} else {
		title = "⚠️ " + name + pick(lang, " 断联", " disconnected")
		body = fmt.Sprintf(pick(lang, "%s 已持续断开约 %d 分钟，请检查。", "%s has been disconnected for about %d minutes; please check."), name, minutes)
		label = "系统告警 · " + legacyName + " 断联"
	}
	labelCode := "system_down"
	titleCode := "system_down_title"
	if recovered {
		labelCode = "system_recovered"
		titleCode = "system_recovered_title"
	} else if remind {
		labelCode = "system_reminder"
		titleCode = "system_reminder_title"
	}
	labelArgs := map[string]string{"source_key": src.key, "source_name": src.label,
		"minutes": fmt.Sprintf("%d", minutes)}
	event := summaryEvent(body, time.Now())
	event.Extra.GenAITitle = title
	if strings.HasPrefix(src.key, "camera:") {
		event.Camera = strings.TrimPrefix(src.key, "camera:")
		event.Extra.CameraName = event.Camera
	}

	if !controls.GlobalEnabled() {
		log.Info().Str("source", src.key).Msg("Disconnect alert dropped - Global switch off")
		recordSystemEntryCoded(event, nil, label+" · 全局通知已关闭", ReasonGlobalSwitchOff, labelCode, labelArgs, titleCode, labelArgs)
		return nil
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
		recordSystemEntryCoded(event, nil, label+" · 没有可用渠道", ReasonNoEligibleProvider, labelCode, labelArgs, titleCode, labelArgs)
		return nil
	}
	config.Internal.Status.LastNotification = time.Now()
	names := senderNames(senders)
	entryID := newLedgerID(time.Now())
	results := deliverAndQueue(senders, event, nil, queueContext{
		kind: queueKindSystem, eligible: true, parentID: entryID, label: label,
	})
	entry := baseEntry(event)
	entry.ID = entryID
	if entry.Camera == "" {
		entry.Camera = "全部相机"
	}
	entry.Kind = KindSystem
	entry.Detail = strings.Join(names, ", ") + " · " + label
	entry.DetailCode = "system"
	entry.DetailArgs = mergeArgs(labelArgs, map[string]string{
		"providers": strings.Join(names, ", "), "label_code": labelCode})
	entry.TitleCode = titleCode
	entry.TitleArgs = labelArgs
	entry.Gates = []GateOutcome{{Gate: "delivery", Outcome: deliveryGateOutcome(results), Detail: deliveryDetail(results)}}
	recordDispatch(entry, results)
	log.Info().Str("source", src.key).Bool("recovered", recovered).Msg("Disconnect alert dispatched")
	return names
}

// publishSentinel snapshots the per-source states into the status the
// console reads, so the sentinel bar and the alerting state machine
// can never disagree. Sources not observed this tick are omitted
// (unknown), never reported ok.
func publishSentinel(observations []disconnectObservation) {
	disconnectMu.Lock()
	defer disconnectMu.Unlock()
	out := make([]models.SentinelSource, 0, len(observations))
	for _, ob := range observations {
		st := disconnectStates[ob.src.key]
		src := models.SentinelSource{Key: ob.src.key, State: "ok"}
		if !ob.ok {
			src.State = "down"
			if st != nil {
				src.DownSince = st.downSince
			}
		}
		out = append(out, src)
	}
	config.Internal.Status.Sentinel = out
}
