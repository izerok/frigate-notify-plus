package notifier

import (
	"encoding/json"
	"fmt"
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
	downSince time.Time // first observed down (zero = currently up)
	alerted   bool      // outage alert already sent for this outage
}

// observe folds one health observation into the state machine and reports
// whether an outage alert or a recovery alert should be sent now.
// graceUntil clamps the outage start so downtime observed during the
// startup grace window does not count toward the threshold.
func (s *disconnectState) observe(ok bool, now time.Time, threshold time.Duration, graceUntil time.Time) (alert, recovered bool) {
	if ok {
		recovered = s.alerted
		s.downSince = time.Time{}
		s.alerted = false
		return false, recovered
	}
	if s.downSince.IsZero() {
		s.downSince = now
		if s.downSince.Before(graceUntil) {
			s.downSince = graceUntil
		}
	}
	if !s.alerted && !now.Before(s.downSince.Add(threshold)) {
		s.alerted = true
		return true, false
	}
	return false, false
}

type disconnectObservation struct {
	src disconnectSource
	ok  bool
}

var (
	disconnectMu     sync.Mutex
	disconnectStates = map[string]*disconnectState{}
	disconnectStart  time.Time
)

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
		alert, recovered := st.observe(ob.ok, now, threshold, graceUntil)
		if alert {
			firings = append(firings, firing{ob.src, false, now.Sub(st.downSince)})
		} else if recovered {
			firings = append(firings, firing{ob.src, true, now.Sub(downSince)})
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
	disconnectMu.Unlock()

	publishSentinel(observations)
	if !alertsOn {
		return
	}
	for _, f := range firings {
		dispatchDisconnectAlert(f.src, f.recovered, f.downFor, cfg.Targets)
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
func dispatchDisconnectAlert(src disconnectSource, recovered bool, downFor time.Duration, targets []models.RoutingTarget) []string {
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
	} else {
		title = "⚠️ " + name + pick(lang, " 断连", " disconnected")
		body = fmt.Sprintf(pick(lang, "%s 已持续断开约 %d 分钟，请检查。", "%s has been disconnected for about %d minutes; please check."), name, minutes)
		label = "系统告警 · " + legacyName + " 断连"
	}
	labelCode := "system_down"
	titleCode := "system_down_title"
	if recovered {
		labelCode = "system_recovered"
		titleCode = "system_recovered_title"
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
	results := deliverToSenders(senders, event, nil)
	entry := baseEntry(event)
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
