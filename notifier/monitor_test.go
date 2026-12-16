package notifier

import (
	"errors"
	"strings"
	"testing"
	"time"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
	"github.com/izerok/frigate-notify-plus/util"
)

func monitorTestSetup(t *testing.T) {
	t.Helper()
	oldConfig := config.ConfigData
	oldStatus := config.Internal.Status
	oldPing, oldSleep := monitorPingFn, monitorSleepFn
	monitorSleepFn = func(time.Duration) {}
	monitorMu.Lock()
	monitorLastCfg = ""
	monitorNextDue = time.Time{}
	monitorMu.Unlock()
	config.Internal.Status.Monitor = ""
	config.Internal.Status.MonitorDetail = models.MonitorStatus{}
	t.Cleanup(func() {
		config.ConfigData = oldConfig
		config.Internal.Status = oldStatus
		monitorPingFn, monitorSleepFn = oldPing, oldSleep
		monitorMu.Lock()
		monitorLastCfg = ""
		monitorNextDue = time.Time{}
		monitorMu.Unlock()
	})
}

// Regression for the startup-only monitor bug: a failed ping must
// stay "error" (it used to be overwritten with "ok"), count
// consecutive failures, and expose only the classified category.
func TestMonitorFailureStaysVisible(t *testing.T) {
	monitorTestSetup(t)
	pings := 0
	monitorPingFn = func(models.Monitor) error {
		pings++
		return &util.HTTPStatusError{Code: 503}
	}
	config.ConfigData.Monitor = models.Monitor{
		Enabled: true, URL: "https://hc-ping.com/secret-uuid", Interval: 60,
	}
	now := time.Date(2026, 12, 16, 10, 0, 0, 0, time.UTC)
	monitorTick(now)
	st := config.Internal.Status
	if st.Monitor != "error" {
		t.Fatalf("monitor status = %q, want error", st.Monitor)
	}
	if st.MonitorDetail.ConsecutiveFailures != 1 ||
		st.MonitorDetail.LastErrorCategory != "http_503" ||
		!st.MonitorDetail.LastAttempt.Equal(now) ||
		!st.MonitorDetail.LastOK.IsZero() {
		t.Errorf("detail = %+v", st.MonitorDetail)
	}
	if pings != 2 {
		t.Errorf("pings=%d, want initial + one quick retry", pings)
	}
	// Next interval: still failing, count grows.
	monitorTick(now.Add(61 * time.Second))
	if got := config.Internal.Status.MonitorDetail.ConsecutiveFailures; got != 2 {
		t.Errorf("consecutive failures = %d, want 2", got)
	}
	// Recovery clears the count and stamps last OK.
	monitorPingFn = func(models.Monitor) error { return nil }
	monitorTick(now.Add(122 * time.Second))
	st = config.Internal.Status
	if st.Monitor != "ok" || st.MonitorDetail.ConsecutiveFailures != 0 ||
		st.MonitorDetail.LastOK.IsZero() || st.MonitorDetail.LastErrorCategory != "" {
		t.Errorf("after recovery: %q %+v", st.Monitor, st.MonitorDetail)
	}
}

// Console changes apply without a restart: enabling pings promptly,
// disabling reports n/a and stops pinging, a URL change re-pings.
func TestMonitorHotReload(t *testing.T) {
	monitorTestSetup(t)
	pings := 0
	monitorPingFn = func(models.Monitor) error { pings++; return nil }
	now := time.Date(2026, 12, 16, 10, 0, 0, 0, time.UTC)

	config.ConfigData.Monitor = models.Monitor{Enabled: false, URL: "https://hc-ping.com/a", Interval: 60}
	monitorTick(now)
	if pings != 0 || config.Internal.Status.Monitor != "n/a" {
		t.Fatalf("disabled: pings=%d status=%q", pings, config.Internal.Status.Monitor)
	}
	config.ConfigData.Monitor.Enabled = true
	monitorTick(now.Add(time.Second))
	if pings != 1 || config.Internal.Status.Monitor != "ok" {
		t.Fatalf("enabled: pings=%d status=%q, want prompt ping", pings, config.Internal.Status.Monitor)
	}
	// Same config, not due: no ping.
	monitorTick(now.Add(30 * time.Second))
	if pings != 1 {
		t.Fatalf("not due but pinged: %d", pings)
	}
	// URL change: prompt ping against the new address.
	config.ConfigData.Monitor.URL = "https://hc-ping.com/b"
	monitorTick(now.Add(31 * time.Second))
	if pings != 2 {
		t.Fatalf("url change: pings=%d, want prompt ping", pings)
	}
	// Disable again: n/a, failures cleared.
	config.ConfigData.Monitor.Enabled = false
	monitorTick(now.Add(32 * time.Second))
	if config.Internal.Status.Monitor != "n/a" {
		t.Fatalf("re-disabled status=%q", config.Internal.Status.Monitor)
	}
}

// The test ping only ever uses the saved URL and refuses when none
// is configured; the secret URL never reaches the status.
func TestMonitorTestPingSavedURLOnly(t *testing.T) {
	monitorTestSetup(t)
	config.ConfigData.Monitor = models.Monitor{Enabled: false}
	if _, err := TestMonitorPing(); err == nil {
		t.Fatal("test ping without a configured URL must fail")
	}
	var pinged string
	monitorPingFn = func(cfg models.Monitor) error {
		pinged = cfg.URL
		return errors.New("connection refused")
	}
	config.ConfigData.Monitor = models.Monitor{
		Enabled: true, URL: "https://hc-ping.com/secret-uuid", Interval: 60,
	}
	status, err := TestMonitorPing()
	if err != nil {
		t.Fatal(err)
	}
	if pinged != "https://hc-ping.com/secret-uuid" {
		t.Errorf("pinged %q, want the saved URL", pinged)
	}
	if status.ConsecutiveFailures != 1 || status.LastErrorCategory == "" {
		t.Errorf("status = %+v, want classified failure", status)
	}
	if strings.Contains(status.LastErrorCategory, "secret") {
		t.Error("status leaks the monitor URL")
	}
}
