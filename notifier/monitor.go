package notifier

import (
	"fmt"
	"sync"
	"time"

	"github.com/rs/zerolog/log"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
	"github.com/izerok/frigate-notify-plus/util"
)

// External heartbeat check-in (dead-man's switch): periodically GET
// the configured monitor URL so an outside service (healthchecks,
// Uptime Kuma push, …) alerts when this process dies. The URL is a
// secret (it carries the check's UUID/token), so it is never logged
// or exposed; status carries only the classified outcome.
//
// The loop reads the live config every second, so enabling,
// disabling, or retuning the check-in in the console takes effect
// without a restart — the previous implementation read the config
// once at startup and, worse, overwrote every failure with "ok", so
// a broken check-in was invisible locally. A failed ping retries
// once after a short delay (the GET is idempotent); consecutive
// failures are counted so the console can show "last OK 14:02,
// 3 failures since" instead of a bare error.

var (
	monitorMu      sync.Mutex
	monitorNextDue time.Time
	monitorLastCfg string // fingerprint of the config last seen
	monitorStarted bool
	monitorNowFn   = time.Now
	monitorPingFn  = pingMonitorURL
	monitorSleepFn = time.Sleep
)

// StartMonitor starts the heartbeat loop for the process lifetime.
// It is a no-op while the monitor is disabled in config.
func StartMonitor() {
	monitorMu.Lock()
	if monitorStarted {
		monitorMu.Unlock()
		return
	}
	monitorStarted = true
	monitorMu.Unlock()
	go func() {
		ticker := time.NewTicker(time.Second)
		for range ticker.C {
			monitorTick(monitorNowFn())
		}
	}()
}

func monitorFingerprint(cfg models.Monitor) string {
	return fmt.Sprintf("%v|%s|%d|%v", cfg.Enabled, cfg.URL, cfg.Interval, cfg.Insecure)
}

func monitorInterval(cfg models.Monitor) time.Duration {
	secs := cfg.Interval
	if secs <= 0 {
		secs = 60
	}
	return time.Duration(secs) * time.Second
}

// monitorTick runs one scheduler pass: publish the config-derived
// status, and ping when due. A config change pings promptly so the
// user sees the new setting take effect.
func monitorTick(now time.Time) {
	cfg := config.ConfigData.Monitor
	monitorMu.Lock()
	fp := monitorFingerprint(cfg)
	changed := fp != monitorLastCfg
	monitorLastCfg = fp
	if changed {
		monitorNextDue = now
	}
	due := cfg.Enabled && cfg.URL != "" && !now.Before(monitorNextDue)
	if due {
		monitorNextDue = now.Add(monitorInterval(cfg))
	}
	monitorMu.Unlock()

	publishMonitorConfig(cfg)
	if due {
		runMonitorPing(cfg, now)
	}
}

func publishMonitorConfig(cfg models.Monitor) {
	st := &config.Internal.Status
	st.MonitorDetail.Enabled = cfg.Enabled
	st.MonitorDetail.URLConfigured = cfg.URL != ""
	st.MonitorDetail.IntervalSeconds = int(monitorInterval(cfg).Seconds())
	if !cfg.Enabled || cfg.URL == "" {
		st.Monitor = "n/a"
		st.MonitorDetail.ConsecutiveFailures = 0
		st.MonitorDetail.LastErrorCategory = ""
	}
}

// pingMonitorURL performs one check-in GET through the notification
// proxy, like the deliveries themselves.
func pingMonitorURL(cfg models.Monitor) error {
	_, err := util.HTTPGetProxied(cfg.URL, cfg.Insecure, "", "")
	return err
}

// runMonitorPing pings once, retrying a single time after 2s on
// failure, and records the classified outcome. It returns whether
// the check-in succeeded.
func runMonitorPing(cfg models.Monitor, now time.Time) bool {
	err := monitorPingFn(cfg)
	if err != nil {
		monitorSleepFn(2 * time.Second)
		err = monitorPingFn(cfg)
	}
	st := &config.Internal.Status
	st.MonitorDetail.LastAttempt = now
	if err != nil {
		class := util.ClassifyError(err)
		st.Monitor = "error"
		st.MonitorDetail.ConsecutiveFailures++
		st.MonitorDetail.LastErrorCategory = class.Code()
		log.Warn().Str("category", class.Code()).
			Int("consecutive_failures", st.MonitorDetail.ConsecutiveFailures).
			Msg("Unable to reach monitoring check-in URL")
		return false
	}
	st.Monitor = "ok"
	st.MonitorDetail.LastOK = now
	st.MonitorDetail.ConsecutiveFailures = 0
	st.MonitorDetail.LastErrorCategory = ""
	log.Debug().Msg("Completed monitoring check-in.")
	return true
}

// TestMonitorPing pings the saved monitor URL once (with the usual
// single retry) for the console's test button. It deliberately
// takes no URL: accepting one from the request would turn the
// endpoint into an SSRF probe. Returns an error when no URL is
// configured; the ping outcome is in the returned status.
func TestMonitorPing() (models.MonitorStatus, error) {
	cfg := config.ConfigData.Monitor
	if cfg.URL == "" {
		return config.Internal.Status.MonitorDetail,
			fmt.Errorf("no monitor URL configured")
	}
	publishMonitorConfig(cfg)
	runMonitorPing(cfg, monitorNowFn())
	// A manual test also resets the schedule, so the next regular
	// check-in is one interval out rather than immediately after.
	monitorMu.Lock()
	monitorNextDue = monitorNowFn().Add(monitorInterval(cfg))
	monitorMu.Unlock()
	return config.Internal.Status.MonitorDetail, nil
}
