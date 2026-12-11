package notifier

import (
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"net/url"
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

// mockBotAPI is a programmable Telegram Bot API for poller tests.
type mockBotAPI struct {
	mu         sync.Mutex
	webhookURL string
	updates    []string // queued getUpdates result payloads (JSON arrays)
	updatesErr string   // when set, getUpdates returns this error envelope
	calls      []string // method names in order
	answers    []string // answerCallbackQuery texts
	edits      []string // editMessageReplyMarkup bodies
	offsets    []int64  // getUpdates offsets seen
}

func (m *mockBotAPI) handler(w http.ResponseWriter, r *http.Request) {
	body, _ := io.ReadAll(r.Body)
	method := filepath.Base(r.URL.Path)
	m.mu.Lock()
	m.calls = append(m.calls, method)
	m.mu.Unlock()
	w.Header().Set("Content-Type", "application/json")
	switch method {
	case "getWebhookInfo":
		fmt.Fprintf(w, `{"ok":true,"result":{"url":%q}}`, m.webhookURL)
	case "getUpdates":
		var req struct {
			Offset int64 `json:"offset"`
		}
		_ = json.Unmarshal(body, &req)
		m.mu.Lock()
		m.offsets = append(m.offsets, req.Offset)
		if m.updatesErr != "" {
			errBody := m.updatesErr
			m.mu.Unlock()
			io.WriteString(w, errBody)
			return
		}
		if len(m.updates) > 0 {
			next := m.updates[0]
			m.updates = m.updates[1:]
			m.mu.Unlock()
			fmt.Fprintf(w, `{"ok":true,"result":%s}`, next)
			return
		}
		m.mu.Unlock()
		// Empty long-poll answer (tests shrink the poll timeout).
		io.WriteString(w, `{"ok":true,"result":[]}`)
	case "answerCallbackQuery":
		var req struct {
			Text string `json:"text"`
		}
		_ = json.Unmarshal(body, &req)
		m.mu.Lock()
		m.answers = append(m.answers, req.Text)
		m.mu.Unlock()
		io.WriteString(w, `{"ok":true,"result":true}`)
	case "editMessageReplyMarkup":
		m.mu.Lock()
		m.edits = append(m.edits, string(body))
		m.mu.Unlock()
		io.WriteString(w, `{"ok":true,"result":true}`)
	default:
		io.WriteString(w, `{"ok":true,"result":{"message_id":555,"date":1,"chat":{"id":42,"type":"private"}}}`)
	}
}

func (m *mockBotAPI) snapshot() (calls, answers, edits []string, offsets []int64) {
	m.mu.Lock()
	defer m.mu.Unlock()
	return append([]string(nil), m.calls...),
		append([]string(nil), m.answers...),
		append([]string(nil), m.edits...),
		append([]int64(nil), m.offsets...)
}

func callbackUpdate(id int64, chatID int64, data string) string {
	return fmt.Sprintf(`[{"update_id":%d,"callback_query":{"id":"q%d","data":%q,"from":{"id":7},"message":{"message_id":99,"chat":{"id":%d}}}}]`,
		id, id, data, chatID)
}

// setupPollerTest points the poller at a mock Bot API with one
// buttons-enabled profile and fast timings; cleanup stops all pollers.
func setupPollerTest(t *testing.T, mock *mockBotAPI) string {
	t.Helper()
	dir := resetMuteStateDir(t)
	srv := httptest.NewServer(http.HandlerFunc(mock.handler))
	origBase, origTimeout, origBackoff := telegramAPIBase, telegramPollTimeout, telegramConflictBackoff
	telegramAPIBase = srv.URL
	telegramPollTimeout = 50 * time.Millisecond
	telegramConflictBackoff = 50 * time.Millisecond

	origProfiles := config.ConfigData.Alerts.Telegram
	config.ConfigData.Alerts.Telegram = []models.Telegram{
		{ChatID: 42, Token: "test-token", ButtonsEnabled: true},
	}
	telegramPollers.mu.Lock()
	telegramPollers.seen = make(map[string]bool)
	telegramPollers.mu.Unlock()

	t.Cleanup(func() {
		config.ConfigData.Alerts.Telegram = nil
		ReconcileTelegramPollers()
		config.ConfigData.Alerts.Telegram = origProfiles
		telegramAPIBase, telegramPollTimeout, telegramConflictBackoff = origBase, origTimeout, origBackoff
		srv.Close()
	})
	return dir
}

func waitFor(t *testing.T, what string, cond func() bool) {
	t.Helper()
	deadline := time.Now().Add(5 * time.Second)
	for time.Now().Before(deadline) {
		if cond() {
			return
		}
		time.Sleep(10 * time.Millisecond)
	}
	t.Fatalf("timed out waiting for %s", what)
}

func TestPollerCallbackMutesCamera(t *testing.T) {
	mock := &mockBotAPI{updates: []string{
		`[]`, // backlog drain (offset=-1)
		callbackUpdate(100, 42, "fn1:m:c:1h:front_door"),
	}}
	dir := setupPollerTest(t, mock)
	ReconcileTelegramPollers()

	waitFor(t, "camera muted", func() bool {
		muted, _ := IsMuted("front_door")
		return muted
	})
	_, answers, edits, offsets := mock.snapshot()
	if len(answers) != 1 || !strings.Contains(answers[0], "front_door") {
		t.Errorf("answers = %v", answers)
	}
	if len(edits) != 1 || !strings.Contains(edits[0], "fn1:r:c:front_door") {
		t.Errorf("edits = %v, want restore keyboard", edits)
	}
	if len(offsets) == 0 || offsets[0] != -1 {
		t.Errorf("first getUpdates offset = %v, want -1 drain", offsets)
	}
	// Offset persisted past the handled update.
	waitFor(t, "offset persisted", func() bool {
		data, err := os.ReadFile(filepath.Join(dir, "telegram_state.json"))
		return err == nil && strings.Contains(string(data), "101")
	})
	if st := TelegramButtonStatuses(); len(st) != 1 || st[0].State != "polling" {
		t.Errorf("status = %+v, want polling", st)
	}
}

func TestPollerBacklogNotExecutedAfterRestart(t *testing.T) {
	mock := &mockBotAPI{updates: []string{
		callbackUpdate(200, 42, "fn1:m:c:1h:front_door"), // queued while down
		callbackUpdate(201, 42, "fn1:m:c:1h:garage"),     // live tap
	}}
	dir := setupPollerTest(t, mock)
	// Stored offset from before the restart: no drain, first batch is the
	// downtime backlog and must not execute.
	saveTelegramOffset(telegramTokenKey("test-token"), 200)
	_ = dir
	ReconcileTelegramPollers()

	waitFor(t, "live tap executed", func() bool {
		muted, _ := IsMuted("garage")
		return muted
	})
	if muted, _ := IsMuted("front_door"); muted {
		t.Error("downtime backlog tap must not execute")
	}
	_, answers, _, _ := mock.snapshot()
	if len(answers) < 1 || !strings.Contains(answers[0], "未执行") {
		t.Errorf("answers = %v, want restart notice first", answers)
	}
}

func TestPollerWebhookConflict(t *testing.T) {
	mock := &mockBotAPI{webhookURL: "https://example.invalid/hook"}
	setupPollerTest(t, mock)
	ReconcileTelegramPollers()

	waitFor(t, "webhook_conflict state", func() bool {
		st := TelegramButtonStatuses()
		return len(st) == 1 && st[0].State == "webhook_conflict"
	})
	calls, _, _, _ := mock.snapshot()
	for _, c := range calls {
		if c == "getUpdates" {
			t.Error("must not poll while a webhook is active")
		}
		if c == "deleteWebhook" {
			t.Error("must never delete the webhook unilaterally")
		}
	}
}

func TestPoller409Conflict(t *testing.T) {
	mock := &mockBotAPI{updatesErr: `{"ok":false,"error_code":409,"description":"Conflict: terminated by other getUpdates request"}`}
	setupPollerTest(t, mock)
	// Stored offset skips the drain so the 409 hits the poll loop.
	saveTelegramOffset(telegramTokenKey("test-token"), 1)
	ReconcileTelegramPollers()

	waitFor(t, "conflict state", func() bool {
		st := TelegramButtonStatuses()
		return len(st) == 1 && st[0].State == "conflict"
	})
}

func TestPollerWhitelistRejectsForeignChat(t *testing.T) {
	mock := &mockBotAPI{updates: []string{
		`[]`,
		callbackUpdate(300, 999, "fn1:m:g:1h"),
	}}
	setupPollerTest(t, mock)
	ReconcileTelegramPollers()

	waitFor(t, "rejection answer", func() bool {
		_, answers, _, _ := mock.snapshot()
		return len(answers) == 1
	})
	if muted, _ := GlobalMuted(); muted {
		t.Error("foreign chat tap must not mute")
	}
}

func TestPollerReconcileStops(t *testing.T) {
	mock := &mockBotAPI{}
	setupPollerTest(t, mock)
	ReconcileTelegramPollers()
	waitFor(t, "poller running", func() bool {
		telegramPollers.mu.Lock()
		defer telegramPollers.mu.Unlock()
		return len(telegramPollers.running) == 1
	})
	config.ConfigData.Alerts.Telegram[0].ButtonsEnabled = false
	ReconcileTelegramPollers()
	telegramPollers.mu.Lock()
	running := len(telegramPollers.running)
	telegramPollers.mu.Unlock()
	if running != 0 {
		t.Errorf("running pollers = %d after disable, want 0", running)
	}
	if st := TelegramButtonStatuses(); len(st) != 1 || st[0].State != "not_enabled" {
		t.Errorf("status = %+v, want not_enabled", st)
	}
}

// TestTelegramSendAndGenAIEditCarryKeyboard drives SendTelegramMessage
// against the mock Bot API: the initial photo and the GenAI caption edit
// must both carry reply_markup (omitting it on edit deletes the keyboard).
func TestTelegramSendAndGenAIEditCarryKeyboard(t *testing.T) {
	resetMuteState(t)
	tg, reqs, mu := newMockTelegram(t)
	defer tg.Close()

	origBot := newTelegramBot
	newTelegramBot = func(profile models.Telegram) (*tgbotapi.BotAPI, error) {
		return tgbotapi.NewBotAPIWithAPIEndpoint(profile.Token, tg.URL+"/bot%s/%s")
	}
	defer func() { newTelegramBot = origBot }()

	origProfiles := config.ConfigData.Alerts.Telegram
	origStatus := config.Internal.Status.Notifications.Telegram
	config.ConfigData.Alerts.Telegram = []models.Telegram{
		{ChatID: 42, Token: "tok", ButtonsEnabled: true},
	}
	config.Internal.Status.Notifications.Telegram = make([]models.NotifierStatus, 1)
	defer func() {
		config.ConfigData.Alerts.Telegram = origProfiles
		config.Internal.Status.Notifications.Telegram = origStatus
	}()

	origTemplates := TemplateFiles
	TemplateFiles = os.DirFS("..")
	defer func() { TemplateFiles = origTemplates }()

	origGet := NotifCacheGet
	NotifCacheGet = func(reviewID, provider string) string { return "555" }
	defer func() { NotifCacheGet = origGet }()

	provider := notifMeta{name: "telegram", index: 0}
	event := models.Event{ID: "evt1", Camera: "front_door", HasSnapshot: true}
	event.Extra.ReviewID = "rev1"
	SendTelegramMessage(event, strings.NewReader("FAKE-SNAPSHOT"), provider)

	genai := event
	genai.Extra.IsGenAIUpdate = true
	genai.Extra.GenAITitle = "有人"
	SendTelegramMessage(genai, nil, provider)

	// Summary-shaped event: no camera, no keyboard.
	summary := models.Event{}
	SendTelegramMessage(summary, nil, provider)

	mu.Lock()
	defer mu.Unlock()
	var photo, edit, text *capturedReq
	for i := range *reqs {
		r := &(*reqs)[i]
		switch r.endpoint {
		case "sendPhoto":
			photo = r
		case "editMessageCaption":
			edit = r
		case "sendMessage":
			text = r
		}
	}
	decoded := func(r *capturedReq) string {
		if r == nil {
			return ""
		}
		d, err := url.QueryUnescape(r.body)
		if err != nil {
			return r.body
		}
		return d
	}
	if photo == nil || !strings.Contains(decoded(photo), "reply_markup") || !strings.Contains(decoded(photo), "fn1:m:c:1h:front_door") {
		t.Errorf("sendPhoto lacks keyboard: %+v", photo)
	}
	if edit == nil || !strings.Contains(decoded(edit), "reply_markup") || !strings.Contains(decoded(edit), "fn1:m:c:1h:front_door") {
		t.Errorf("GenAI editMessageCaption lacks keyboard: %+v", edit)
	}
	if text == nil || strings.Contains(text.body, "reply_markup") {
		t.Errorf("summary sendMessage must carry no keyboard: %+v", text)
	}
}
