package notifier

import (
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/controls"
	"github.com/izerok/frigate-notify-plus/models"
)

// gateSetup resets every piece of shared state the send path reads: a fresh
// controls store (global ON, no custom switches), a webhook-only config
// pointing at a local counting HTTP server, and empty history/cooldown/cap.
// Everything but config.ConfigFile is restored on cleanup (see the note
// there); other tests in this package never see the gates. The webhook posts are counted server-side (not by mocking
// http.DefaultTransport) because the send path asserts the default
// transport is a *http.Transport when it builds the proxy-aware client.
func gateSetup(t *testing.T) (posts chan struct{}) {
	t.Helper()
	origConfig := config.ConfigData
	origLast := config.Internal.Status.LastNotification
	origWebhookStatus := config.Internal.Status.Notifications.Webhook
	origHistoryFile := historyFile
	dir := t.TempDir()
	// Scratch dir for the post-test store reset (os.MkdirTemp, not
	// t.TempDir: later tests in this binary may still persist the
	// store, and the dir must outlive this test).
	cleanDir, err := os.MkdirTemp("", "fnp-gates-clean-")
	if err != nil {
		t.Fatal(err)
	}
	config.ConfigFile = filepath.Join(dir, "config.yml")
	controls.LoadSwitches()
	posts = make(chan struct{}, 16)
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		posts <- struct{}{}
		w.WriteHeader(http.StatusOK)
	}))
	config.ConfigData = config.Config{
		Frigate: models.Frigate{Server: "http://frigate.test"},
		Alerts: models.Alerts{
			General: models.General{Cooldown: 60},
			Webhook: []models.Webhook{{
				AlertCommon: models.AlertCommon{Enabled: true},
				Server:      srv.URL, Method: "POST",
			}},
		},
	}
	config.Internal.Status.Notifications.Webhook = make([]models.NotifierStatus, 1)
	config.Internal.Status.LastNotification = time.Time{}
	notificationCooldown = cooldownTracker{}
	visitMerge = visitTracker{}
	hourlyCap = hourlyCapTracker{now: time.Now}
	ClearHistory()
	historyMu.Lock()
	historyFile = ""
	historyMu.Unlock()
	t.Cleanup(func() {
		srv.Close()
		config.ConfigData = origConfig
		config.Internal.Status.LastNotification = origLast
		config.Internal.Status.Notifications.Webhook = origWebhookStatus
		// Reset the store to defaults so no gate switch leaks into the
		// next test. LoadSwitches only seeds defaults when the file is
		// missing, so point it at a fresh dir — reloading this test's
		// own file would keep the OFF switches (a leaked sched_off
		// switch blocks dispatchSummary for every later test).
		// ConfigFile is deliberately left pointing at that scratch dir
		// instead of restored: once the store is loaded, any later test
		// that ensures a camera switch persists switches.json next to
		// ConfigFile, and the original value ("") would land that file
		// in the repo tree.
		config.ConfigFile = filepath.Join(cleanDir, "config.yml")
		controls.LoadSwitches()
		ClearHistory()
		historyMu.Lock()
		historyFile = origHistoryFile
		historyMu.Unlock()
		notificationCooldown = cooldownTracker{}
		visitMerge = visitTracker{}
		hourlyCap = hourlyCapTracker{now: time.Now}
	})
	return posts
}

// waitPosts fails unless n webhook posts arrive within the timeout. Sends
// run in goroutines, so a delivery is only observable by waiting for it.
func waitPosts(t *testing.T, posts chan struct{}, n int) {
	t.Helper()
	timeout := time.After(5 * time.Second)
	for i := 0; i < n; i++ {
		select {
		case <-posts:
		case <-timeout:
			t.Fatalf("only %d of %d webhook posts arrived", i, n)
		}
	}
}

// drainPosts fails if any webhook post arrives within a short window.
func drainPosts(t *testing.T, posts chan struct{}) {
	t.Helper()
	select {
	case <-posts:
		t.Fatal("unexpected webhook post arrived")
	case <-time.After(500 * time.Millisecond):
	}
}

// latestHistoryDetail returns the newest history entry's detail and ok flag.
func latestHistoryDetail(t *testing.T) (string, bool) {
	t.Helper()
	h := History()
	if len(h) == 0 {
		return "", false
	}
	return h[0].Detail, h[0].OK
}

// gateSwitch creates a custom switch of the given kind, ON or OFF.
func gateSwitch(t *testing.T, slug, kind string, enabled bool) {
	t.Helper()
	if _, err := controls.CreateSwitch(slug, slug, controls.Target{Kind: kind}); err != nil {
		t.Fatal(err)
	}
	if _, err := controls.SetSwitch(slug, enabled, controls.SourceAPI); err != nil {
		t.Fatal(err)
	}
}

func TestInstantGateBlocksSendAlert(t *testing.T) {
	posts := gateSetup(t)
	gateSwitch(t, "instant_off", controls.TargetInstant, false)
	ev := models.Event{Camera: "front_door", ID: "gate-instant-1"}
	sendAlert([]models.Event{ev}, sendOptions{})
	drainPosts(t, posts)
	detail, ok := latestHistoryDetail(t)
	if ok || !strings.Contains(detail, "即时通知已关闭") {
		t.Fatalf("drop history = ok:%v detail:%q, want a failed entry with 即时通知已关闭", ok, detail)
	}
	if !notificationCooldown.lastGlobal.IsZero() {
		t.Fatal("a gate-dropped alert must not consume a cooldown")
	}
	// A GenAI caption edit is instant too: the same gate drops it.
	upd := models.Event{Camera: "front_door", ID: "gate-instant-2", Extra: models.ExtraFields{IsGenAIUpdate: true, ReviewID: "rev-gate"}}
	sendAlert([]models.Event{upd}, sendOptions{})
	drainPosts(t, posts)
	// Flip the switch on: the same alert now goes out.
	if _, err := controls.SetSwitch("instant_off", true, controls.SourceAPI); err != nil {
		t.Fatal(err)
	}
	sendAlert([]models.Event{ev}, sendOptions{})
	waitPosts(t, posts, 1)
}

func TestScheduledGateBlocksSummary(t *testing.T) {
	posts := gateSetup(t)
	gateSwitch(t, "sched_off", controls.TargetScheduled, false)
	ev := models.Event{Camera: "front_door", ID: "gate-sched-1"}
	if names := dispatchSummary(ev, nil, "定时总结 测试"); names != nil {
		t.Fatalf("dispatchSummary returned %v, want nil while the scheduled switch is OFF", names)
	}
	drainPosts(t, posts)
	detail, ok := latestHistoryDetail(t)
	if ok || !strings.Contains(detail, "定时通知已关闭") {
		t.Fatalf("drop history = ok:%v detail:%q, want a failed entry with 定时通知已关闭", ok, detail)
	}
	// Flip the switch on: the same summary now goes out.
	if _, err := controls.SetSwitch("sched_off", true, controls.SourceAPI); err != nil {
		t.Fatal(err)
	}
	if names := dispatchSummary(ev, nil, "定时总结 测试"); len(names) == 0 {
		t.Fatal("dispatchSummary returned no senders with the scheduled switch ON")
	}
	waitPosts(t, posts, 1)
}

func TestInstantGateDoesNotBlockSummary(t *testing.T) {
	posts := gateSetup(t)
	gateSwitch(t, "instant_off", controls.TargetInstant, false)
	ev := models.Event{Camera: "front_door", ID: "gate-cross-1"}
	if names := dispatchSummary(ev, nil, "定时总结 测试"); len(names) == 0 {
		t.Fatal("an instant switch OFF must not block a scheduled summary")
	}
	waitPosts(t, posts, 1)
}

func TestScheduledGateDoesNotBlockAlert(t *testing.T) {
	posts := gateSetup(t)
	gateSwitch(t, "sched_off", controls.TargetScheduled, false)
	ev := models.Event{Camera: "front_door", ID: "gate-cross-2"}
	sendAlert([]models.Event{ev}, sendOptions{})
	waitPosts(t, posts, 1)
}

func TestBothGatesOffBlocksBoth(t *testing.T) {
	posts := gateSetup(t)
	gateSwitch(t, "instant_off", controls.TargetInstant, false)
	gateSwitch(t, "sched_off", controls.TargetScheduled, false)
	ev := models.Event{Camera: "front_door", ID: "gate-both-1"}
	sendAlert([]models.Event{ev}, sendOptions{})
	drainPosts(t, posts)
	if names := dispatchSummary(ev, nil, "定时总结 测试"); names != nil {
		t.Fatalf("dispatchSummary returned %v, want nil with both gates OFF", names)
	}
	drainPosts(t, posts)
}

func TestTestAlertBypassesBothGates(t *testing.T) {
	posts := gateSetup(t)
	gateSwitch(t, "instant_off", controls.TargetInstant, false)
	gateSwitch(t, "sched_off", controls.TargetScheduled, false)
	ev := models.Event{Camera: "front_door", ID: "gate-test-1"}
	SendTestAlert([]models.Event{ev})
	waitPosts(t, posts, 1)
}
