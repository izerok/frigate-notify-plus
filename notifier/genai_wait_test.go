package notifier

import (
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	tgbotapi "github.com/OvyFlash/telegram-bot-api"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
)

// genaiWaitCapture records webhook deliveries per host.
type genaiWaitCapture struct {
	mu     sync.Mutex
	bodies map[string][]string
}

func (c *genaiWaitCapture) count(host string) int {
	c.mu.Lock()
	defer c.mu.Unlock()
	return len(c.bodies[host])
}

func (c *genaiWaitCapture) last(host string) string {
	c.mu.Lock()
	defer c.mu.Unlock()
	if len(c.bodies[host]) == 0 {
		return ""
	}
	return c.bodies[host][len(c.bodies[host])-1]
}

func (c *genaiWaitCapture) waitCount(t *testing.T, host string, want int) {
	t.Helper()
	deadline := time.Now().Add(5 * time.Second)
	for time.Now().Before(deadline) {
		if c.count(host) >= want {
			return
		}
		time.Sleep(10 * time.Millisecond)
	}
	t.Fatalf("host %s: got %d deliveries, want %d", host, c.count(host), want)
}

// setupGenAIWait installs two webhook profiles — #0 send_after_genai,
// #1 immediate — plus a capturing transport. Returns the capture.
func setupGenAIWait(t *testing.T) *genaiWaitCapture {
	t.Helper()
	visitMerge = visitTracker{}
	origConfig := config.ConfigData
	origWebhookStatus := config.Internal.Status.Notifications.Webhook
	t.Cleanup(func() {
		config.ConfigData = origConfig
		config.Internal.Status.Notifications.Webhook = origWebhookStatus
		notificationCooldown = cooldownTracker{}
		visitMerge = visitTracker{}
		heldMu.Lock()
		for id, h := range heldByID {
			if h.timer != nil {
				h.timer.Stop()
			}
			delete(heldByID, id)
		}
		heldFile = ""
		heldMu.Unlock()
		ClearHistory()
	})
	cap := &genaiWaitCapture{bodies: make(map[string][]string)}
	hook := func(name string) *httptest.Server {
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			body, _ := io.ReadAll(r.Body)
			cap.mu.Lock()
			cap.bodies[name] = append(cap.bodies[name], string(body))
			cap.mu.Unlock()
			io.WriteString(w, "ok")
		}))
		t.Cleanup(srv.Close)
		return srv
	}
	heldSrv, nowSrv := hook("held"), hook("now")
	frigateSrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		io.WriteString(w, "snapshot-bytes")
	}))
	t.Cleanup(frigateSrv.Close)

	config.ConfigData = config.Config{
		Frigate: models.Frigate{Server: frigateSrv.URL},
		Alerts: models.Alerts{
			General: models.General{
				VisitMerge:   "off", // subject is the GenAI hold, not merging
				MaxSnapRetry: 1,
				GenAI: models.GenAIConfig{
					Enabled:            models.BoolPtr(true),
					UpdateNotif:        models.BoolPtr(true),
					WaitTimeoutSeconds: models.IntPtr(3600),
				},
			},
			Webhook: []models.Webhook{
				{AlertCommon: models.AlertCommon{Enabled: true, SendAfterGenAI: true}, Server: heldSrv.URL + "/hook", Method: "POST"},
				{AlertCommon: models.AlertCommon{Enabled: true}, Server: nowSrv.URL + "/hook", Method: "POST"},
			},
		},
	}
	config.Internal.Status.Notifications.Webhook = make([]models.NotifierStatus, 2)
	notificationCooldown = cooldownTracker{}
	visitMerge = visitTracker{}
	ClearHistory()

	return cap
}

func genaiWaitEvent(reviewID string) models.Event {
	ev := models.Event{Camera: "front_door", ID: "evt-" + reviewID, Label: "person", HasSnapshot: true}
	ev.Extra.ReviewID = reviewID
	return ev
}

func genaiUpdateEvent(reviewID string) models.Event {
	ev := genaiWaitEvent(reviewID)
	ev.Extra.IsGenAIUpdate = true
	ev.Extra.GenAITitle = "有人在门口"
	ev.Extra.GenAISummary = "一个人站在前门台阶上。"
	ev.Extra.GenAIThreatLevel = "Normal"
	return ev
}

func TestGenAIWaitHoldAndRelease(t *testing.T) {
	cap := setupGenAIWait(t)

	SendAlert([]models.Event{genaiWaitEvent("rev1")})
	cap.waitCount(t, "now", 1)
	if got := cap.count("held"); got != 0 {
		t.Fatalf("held profile sent immediately: %d deliveries", got)
	}
	if !HasHeld("rev1") {
		t.Fatal("hold not registered")
	}

	SendAlert([]models.Event{genaiUpdateEvent("rev1")})
	cap.waitCount(t, "held", 1)
	cap.waitCount(t, "now", 2) // immediate profile gets the normal update
	if HasHeld("rev1") {
		t.Fatal("hold not claimed on release")
	}
	if body := cap.last("held"); !strings.Contains(body, "有人在门口") {
		t.Errorf("released notification lacks GenAI content: %s", body)
	}

	var heldSeen, releasedSeen bool
	for _, e := range History() {
		if e.Held {
			heldSeen = true
		}
		if strings.Contains(e.Detail, "GenAI 生成后发送") {
			releasedSeen = true
		}
	}
	if !heldSeen || !releasedSeen {
		t.Errorf("history missing held/released entries: held=%v released=%v", heldSeen, releasedSeen)
	}
}

func TestGenAIWaitTimeoutFallbackAndLateUpdate(t *testing.T) {
	cap := setupGenAIWait(t)

	SendAlert([]models.Event{genaiWaitEvent("rev2")})
	cap.waitCount(t, "now", 1)

	expireHeld("rev2")
	cap.waitCount(t, "held", 1)
	if body := cap.last("held"); strings.Contains(body, "有人在门口") {
		t.Errorf("timeout fallback unexpectedly carries GenAI content: %s", body)
	}

	// Late GenAI update takes the normal update path for both profiles.
	SendAlert([]models.Event{genaiUpdateEvent("rev2")})
	cap.waitCount(t, "held", 2)
	cap.waitCount(t, "now", 2)
	if body := cap.last("held"); !strings.Contains(body, "有人在门口") {
		t.Errorf("late update lacks GenAI content: %s", body)
	}
}

func TestGenAIWaitHeldOnlyRelease(t *testing.T) {
	cap := setupGenAIWait(t)

	SendAlert([]models.Event{genaiWaitEvent("rev3")})
	cap.waitCount(t, "now", 1)

	// update_notif off: only the held profile is released.
	SendGenAIHeldRelease([]models.Event{genaiUpdateEvent("rev3")})
	cap.waitCount(t, "held", 1)
	time.Sleep(100 * time.Millisecond)
	if got := cap.count("now"); got != 1 {
		t.Fatalf("held-only release sent an update to the immediate profile: %d deliveries", got)
	}
}

func TestGenAIWaitMuteDuringWaitSuppresses(t *testing.T) {
	cap := setupGenAIWait(t)

	SendAlert([]models.Event{genaiWaitEvent("rev4")})
	cap.waitCount(t, "now", 1)

	if _, err := MuteCamera("front_door", 30); err != nil {
		t.Fatalf("mute: %v", err)
	}
	t.Cleanup(func() { MuteCameraUntil("front_door", time.Now().Add(-time.Minute)) })

	expireHeld("rev4")
	time.Sleep(100 * time.Millisecond)
	if got := cap.count("held"); got != 0 {
		t.Fatalf("held notification sent despite mute during wait: %d deliveries", got)
	}
	var droppedSeen bool
	for _, e := range History() {
		if e.DetailCode == "held_muted" && strings.Contains(e.Detail, "等 GenAI 的这条首发被静默拦下") {
			droppedSeen = true
		}
	}
	if !droppedSeen {
		t.Error("history missing dropped entry")
	}
}

func TestGenAIWaitNoHoldCases(t *testing.T) {
	cap := setupGenAIWait(t)

	// GenAI disabled: flag inert, immediate send.
	config.ConfigData.Alerts.General.GenAI.Enabled = models.BoolPtr(false)
	SendAlert([]models.Event{genaiWaitEvent("rev5")})
	cap.waitCount(t, "held", 1)
	if HasHeld("rev5") {
		t.Fatal("hold registered while GenAI disabled")
	}

	// Alert already carrying GenAI data: nothing to wait for.
	config.ConfigData.Alerts.General.GenAI.Enabled = models.BoolPtr(true)
	ev := genaiWaitEvent("rev6")
	ev.Extra.GenAITitle = "已生成"
	SendAlert([]models.Event{ev})
	cap.waitCount(t, "held", 2)
	if HasHeld("rev6") {
		t.Fatal("hold registered for alert already carrying GenAI data")
	}

	// No review ID (events mode / audio-only): immediate send.
	ev = genaiWaitEvent("")
	ev.ID = "evt-noreview"
	SendAlert([]models.Event{ev})
	cap.waitCount(t, "held", 3)
}

func TestGenAIWaitPersistenceResume(t *testing.T) {
	cap := setupGenAIWait(t)
	file := filepath.Join(t.TempDir(), "genai_wait.json")
	SetGenAIWaitFile(file)

	SendAlert([]models.Event{genaiWaitEvent("rev7")})
	cap.waitCount(t, "now", 1)
	if _, err := os.Stat(file); err != nil {
		t.Fatalf("hold file not written: %v", err)
	}

	// Simulate a restart: drop in-memory state, reload from disk.
	heldMu.Lock()
	for id, h := range heldByID {
		if h.timer != nil {
			h.timer.Stop()
		}
		delete(heldByID, id)
	}
	heldMu.Unlock()
	SetGenAIWaitFile(file)
	if !HasHeld("rev7") {
		t.Fatal("hold not resumed after restart")
	}

	SendAlert([]models.Event{genaiUpdateEvent("rev7")})
	cap.waitCount(t, "held", 1)
	if body := cap.last("held"); !strings.Contains(body, "有人在门口") {
		t.Errorf("resumed release lacks GenAI content: %s", body)
	}
}

func TestGenAIWaitExpiredOnLoadSendsFallback(t *testing.T) {
	cap := setupGenAIWait(t)
	file := filepath.Join(t.TempDir(), "genai_wait.json")
	stored := []*heldAlert{{
		ReviewID: "rev8",
		Events:   []models.Event{genaiWaitEvent("rev8")},
		Senders:  []heldSenderKey{{Name: "webhook", Index: 0}},
		Deadline: time.Now().Add(-time.Minute),
	}}
	data, err := json.Marshal(stored)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(file, data, 0o644); err != nil {
		t.Fatal(err)
	}
	SetGenAIWaitFile(file)
	cap.waitCount(t, "held", 1)
	if HasHeld("rev8") {
		t.Fatal("expired hold still pending after load")
	}
}

// TestGenAIWaitTelegramSingleSend: a held Telegram profile receives ONE
// finished message (sendPhoto with GenAI caption + silence keyboard),
// never a snapshot-first message plus a caption edit.
func TestGenAIWaitTelegramSingleSend(t *testing.T) {
	setupGenAIWait(t)
	tg, reqs, mu := newMockTelegram(t)
	defer tg.Close()

	origBot := newTelegramBot
	origTemplates := TemplateFiles
	t.Cleanup(func() { newTelegramBot, TemplateFiles = origBot, origTemplates })
	newTelegramBot = func(profile models.Telegram) (*tgbotapi.BotAPI, error) {
		return tgbotapi.NewBotAPIWithAPIEndpoint("token", tg.URL+"/bot%s/%s")
	}
	TemplateFiles = os.DirFS("..")

	config.ConfigData.Alerts.Webhook = nil
	config.ConfigData.Alerts.Telegram = []models.Telegram{{
		AlertCommon:    models.AlertCommon{Enabled: true, SendAfterGenAI: true},
		ChatID:         1,
		Token:          "token",
		ButtonsEnabled: true,
	}}
	origTgStatus := config.Internal.Status.Notifications.Telegram
	config.Internal.Status.Notifications.Telegram = make([]models.NotifierStatus, 1)
	t.Cleanup(func() { config.Internal.Status.Notifications.Telegram = origTgStatus })

	SendAlert([]models.Event{genaiWaitEvent("rev9")})
	time.Sleep(100 * time.Millisecond)
	mu.Lock()
	n := len(*reqs)
	mu.Unlock()
	if n != 0 {
		t.Fatalf("telegram sent before GenAI arrived: %d requests", n)
	}

	SendAlert([]models.Event{genaiUpdateEvent("rev9")})
	deadline := time.Now().Add(5 * time.Second)
	for {
		mu.Lock()
		n = len(*reqs)
		mu.Unlock()
		if n >= 1 || time.Now().After(deadline) {
			break
		}
		time.Sleep(10 * time.Millisecond)
	}
	mu.Lock()
	defer mu.Unlock()
	var calls []capturedReq
	for _, r := range *reqs {
		if r.endpoint != "getMe" {
			calls = append(calls, r)
		}
	}
	if len(calls) != 1 {
		t.Fatalf("expected exactly 1 telegram call, got %d: %+v", len(calls), calls)
	}
	if calls[0].endpoint != "sendPhoto" {
		t.Errorf("expected sendPhoto, got %q", calls[0].endpoint)
	}
	if !strings.Contains(calls[0].body, "有人在门口") {
		t.Errorf("single send lacks GenAI caption: %s", calls[0].body)
	}
	if !strings.Contains(calls[0].body, "reply_markup") {
		t.Errorf("single send lacks silence keyboard: %s", calls[0].body)
	}
}
