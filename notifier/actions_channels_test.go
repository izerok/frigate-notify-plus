package notifier

import (
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"
	"testing/fstest"
	"time"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
	"github.com/izerok/frigate-notify-plus/util"
)

// channelCapture records requests a mock channel server received.
type channelCapture struct {
	mu       sync.Mutex
	requests []capturedRequest
}

type capturedRequest struct {
	method  string
	path    string
	headers http.Header
	body    string
}

func (c *channelCapture) server(t *testing.T, response string) *httptest.Server {
	t.Helper()
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		body, _ := io.ReadAll(r.Body)
		c.mu.Lock()
		c.requests = append(c.requests, capturedRequest{r.Method, r.URL.Path, r.Header.Clone(), string(body)})
		c.mu.Unlock()
		w.Header().Set("Content-Type", "application/json")
		_, _ = w.Write([]byte(response))
	}))
	t.Cleanup(srv.Close)
	return srv
}

func (c *channelCapture) all() []capturedRequest {
	c.mu.Lock()
	defer c.mu.Unlock()
	return append([]capturedRequest(nil), c.requests...)
}

func setupChannelTemplates(t *testing.T) {
	t.Helper()
	origTemplates := TemplateFiles
	origTimeout, origAttempts := util.HTTPTimeout, util.HTTPMaxAttempts
	TemplateFiles = fstest.MapFS{
		"templates/plaintext.template": {Data: []byte("alert body")},
		"templates/markdown.template":  {Data: []byte("alert body")},
	}
	util.HTTPTimeout = 5
	util.HTTPMaxAttempts = 1
	t.Cleanup(func() {
		TemplateFiles = origTemplates
		util.HTTPTimeout, util.HTTPMaxAttempts = origTimeout, origAttempts
	})
	config.ConfigData.Alerts.General.Title = "Frigate Alert"
}

func actionEvent() models.Event {
	ev := models.Event{ID: "evt-1", Camera: "front_door", Label: "person", HasClip: true}
	ev.Extra.ReviewID = "rev-chan"
	ev.Extra.ReviewLink = "http://frigate.test/review/rev-chan"
	ev.Extra.EventLink = "http://frigate.test/event/evt-1"
	return ev
}

func TestNtfyActionButtonsAndClickDemotion(t *testing.T) {
	setupActions(t)
	setupChannelTemplates(t)
	cap := &channelCapture{}
	srv := cap.server(t, `{"id":"x"}`)
	config.ConfigData.Alerts.Ntfy = []models.Ntfy{{
		AlertCommon:    models.AlertCommon{Enabled: true},
		Server:         srv.URL,
		Topic:          "alerts",
		ActionsEnabled: models.BoolPtr(true),
	}}
	config.Internal.Status.Notifications.Ntfy = make([]models.NotifierStatus, 1)

	res := SendNtfyPush(actionEvent(), nil, notifMeta{name: "ntfy", index: 0})
	if !res.OK {
		t.Fatalf("send failed: %+v", res)
	}
	reqs := cap.all()
	if len(reqs) != 1 {
		t.Fatalf("requests = %d", len(reqs))
	}
	h := reqs[0].headers
	actions := h.Get("X-Actions")
	if strings.Count(actions, "http,") != 3 {
		t.Errorf("X-Actions = %q, want 3 http actions", actions)
	}
	if strings.Contains(actions, "view,") {
		t.Errorf("view action not demoted: %q", actions)
	}
	if h.Get("X-Click") != "http://frigate.test/review/rev-chan" {
		t.Errorf("X-Click = %q, want review link", h.Get("X-Click"))
	}
	if h.Get("X-Sequence-ID") != reviewSequenceID("rev-chan") {
		t.Errorf("X-Sequence-ID = %q", h.Get("X-Sequence-ID"))
	}
	// The ack token in the header verifies and applies.
	var ackToken string
	for _, part := range strings.Split(actions, "; ") {
		if strings.Contains(part, "确认") {
			for _, field := range strings.Split(part, ", ") {
				if strings.HasPrefix(field, "headers.X-FN-Action-Token=") {
					ackToken = strings.TrimPrefix(field, "headers.X-FN-Action-Token=")
				}
			}
			if !strings.Contains(part, "clear=true") {
				t.Errorf("ack action should clear: %q", part)
			}
		}
	}
	if ackToken == "" {
		t.Fatalf("no ack token in %q", actions)
	}
	applied, err := ApplySignedAction(ackToken, "callback")
	if err != nil || !applied.Acked {
		t.Fatalf("apply ack token = %+v, %v", applied, err)
	}
	// Ack sync cleared the ntfy copy via sequence_id.
	reqs = cap.all()
	if len(reqs) != 2 || reqs[1].method != http.MethodPut ||
		reqs[1].path != "/alerts/"+reviewSequenceID("rev-chan")+"/clear" {
		t.Errorf("ack clear request = %+v", reqs)
	}
}

func TestNtfyButtonsOffKeepsViewAction(t *testing.T) {
	setupActions(t)
	setupChannelTemplates(t)
	cap := &channelCapture{}
	srv := cap.server(t, `{"id":"x"}`)
	config.ConfigData.Alerts.Ntfy = []models.Ntfy{{
		AlertCommon: models.AlertCommon{Enabled: true},
		Server:      srv.URL, Topic: "alerts",
	}}
	if res := SendNtfyPush(actionEvent(), nil, notifMeta{name: "ntfy", index: 0}); !res.OK {
		t.Fatalf("send failed: %+v", res)
	}
	h := cap.all()[0].headers
	if !strings.HasPrefix(h.Get("X-Actions"), "view, Review Event,") {
		t.Errorf("X-Actions = %q, want classic view action", h.Get("X-Actions"))
	}
	if h.Get("X-Sequence-ID") != "" || h.Get("X-Click") != "" {
		t.Errorf("sequence/click set while buttons off: %q %q", h.Get("X-Sequence-ID"), h.Get("X-Click"))
	}

	// Buttons on but no callback address: same classic shape.
	config.ConfigData.Alerts.Ntfy[0].ActionsEnabled = models.BoolPtr(true)
	config.ConfigData.Alerts.Actions.CallbackBaseURL = ""
	if res := SendNtfyPush(actionEvent(), nil, notifMeta{name: "ntfy", index: 0}); !res.OK {
		t.Fatalf("send failed: %+v", res)
	}
	h = cap.all()[1].headers
	if !strings.HasPrefix(h.Get("X-Actions"), "view,") {
		t.Errorf("X-Actions without callback = %q, want view", h.Get("X-Actions"))
	}
}

func TestGotifyActionButtonsClickAndTokenHeader(t *testing.T) {
	setupActions(t)
	setupChannelTemplates(t)
	cap := &channelCapture{}
	srv := cap.server(t, `{"id":1}`)
	config.ConfigData.Alerts.Gotify = []models.Gotify{{
		AlertCommon:    models.AlertCommon{Enabled: true},
		Server:         srv.URL,
		Token:          "app-token",
		ActionsEnabled: models.BoolPtr(true),
	}}
	if res := SendGotifyPush(actionEvent(), notifMeta{name: "gotify", index: 0}); !res.OK {
		t.Fatalf("send failed: %+v", res)
	}
	req := cap.all()[0]
	if req.path != "/message" {
		t.Errorf("path = %q, want /message (token must not ride the URL)", req.path)
	}
	if req.headers.Get("X-Gotify-Key") != "app-token" {
		t.Errorf("X-Gotify-Key = %q", req.headers.Get("X-Gotify-Key"))
	}
	var payload struct {
		Extras struct {
			Notification struct {
				Click *struct {
					URL string `json:"url"`
				} `json:"click"`
			} `json:"client::notification"`
			Action *struct {
				Buttons []struct {
					Label string `json:"label"`
					HTTP  struct {
						Method  string            `json:"method"`
						URL     string            `json:"url"`
						Headers map[string]string `json:"headers"`
					} `json:"http"`
				} `json:"buttons"`
			} `json:"client::action"`
		} `json:"extras"`
	}
	if err := json.Unmarshal([]byte(req.body), &payload); err != nil {
		t.Fatal(err)
	}
	if payload.Extras.Notification.Click == nil ||
		payload.Extras.Notification.Click.URL != "http://frigate.test/review/rev-chan" {
		t.Errorf("click = %+v, want review link", payload.Extras.Notification.Click)
	}
	if payload.Extras.Action == nil || len(payload.Extras.Action.Buttons) != 3 {
		t.Fatalf("buttons = %+v, want 3", payload.Extras.Action)
	}
	btn := payload.Extras.Action.Buttons[0]
	if btn.HTTP.Method != "POST" || btn.HTTP.URL != "http://192.0.2.10:8000/api/v1/actions/callback" {
		t.Errorf("button http = %+v", btn.HTTP)
	}
	applied, err := ApplySignedAction(btn.HTTP.Headers["X-FN-Action-Token"], "callback")
	if err != nil || !applied.Acked {
		t.Errorf("gotify ack token apply = %+v, %v", applied, err)
	}
}

func TestBarkInPlaceIDAndAckSync(t *testing.T) {
	setupActions(t)
	setupChannelTemplates(t)
	cap := &channelCapture{}
	srv := cap.server(t, `{"code":200,"message":"success"}`)
	config.ConfigData.Alerts.Bark = []models.Bark{{
		AlertCommon: models.AlertCommon{Enabled: true},
		Server:      srv.URL, DeviceKey: "devicekey",
	}}
	ev := actionEvent()
	if res := SendBark(ev, notifMeta{name: "bark", index: 0}); !res.OK {
		t.Fatalf("send failed: %+v", res)
	}
	// GenAI update: same id, replaces in place.
	ev.Extra.IsGenAIUpdate = true
	if res := SendBark(ev, notifMeta{name: "bark", index: 0}); !res.OK {
		t.Fatalf("update failed: %+v", res)
	}
	reqs := cap.all()
	if len(reqs) != 2 {
		t.Fatalf("requests = %d", len(reqs))
	}
	for i, req := range reqs {
		var body map[string]interface{}
		if err := json.Unmarshal([]byte(req.body), &body); err != nil {
			t.Fatal(err)
		}
		if body["id"] != reviewSequenceID("rev-chan") {
			t.Errorf("request %d id = %v, want stable review id", i, body["id"])
		}
	}

	// Ack elsewhere: default update copy (passive, acknowledged).
	if _, err := ApplyAction(Action{Kind: ActionAck, Camera: "front_door", ReviewID: "rev-chan"}, "ntfy"); err != nil {
		t.Fatal(err)
	}
	reqs = cap.all()
	if len(reqs) != 3 {
		t.Fatalf("requests after ack = %d, want ack sync", len(reqs))
	}
	var ackBody map[string]interface{}
	_ = json.Unmarshal([]byte(reqs[2].body), &ackBody)
	if ackBody["id"] != reviewSequenceID("rev-chan") || ackBody["level"] != "passive" {
		t.Errorf("ack update body = %v", ackBody)
	}
	if _, hasDelete := ackBody["delete"]; hasDelete {
		t.Errorf("ack update must not delete by default: %v", ackBody)
	}
}

func TestBarkAckDeleteAndUpdateOff(t *testing.T) {
	setupActions(t)
	setupChannelTemplates(t)
	cap := &channelCapture{}
	srv := cap.server(t, `{"code":200,"message":"success"}`)
	config.ConfigData.Alerts.Bark = []models.Bark{{
		AlertCommon: models.AlertCommon{Enabled: true},
		Server:      srv.URL, DeviceKey: "devicekey", AckAction: "delete",
	}}
	if _, err := ApplyAction(Action{Kind: ActionAck, Camera: "front_door", ReviewID: "rev-del"}, "telegram"); err != nil {
		t.Fatal(err)
	}
	reqs := cap.all()
	if len(reqs) != 1 {
		t.Fatalf("requests = %d, want delete sync", len(reqs))
	}
	var body map[string]interface{}
	_ = json.Unmarshal([]byte(reqs[0].body), &body)
	if body["delete"] != float64(1) || body["id"] != reviewSequenceID("rev-del") {
		t.Errorf("delete body = %v", body)
	}

	// update_in_place off: no id on sends, no ack sync.
	config.ConfigData.Alerts.Bark[0].UpdateInPlace = models.BoolPtr(false)
	if res := SendBark(actionEvent(), notifMeta{name: "bark", index: 0}); !res.OK {
		t.Fatalf("send failed: %+v", res)
	}
	reqs = cap.all()
	body = map[string]interface{}{}
	_ = json.Unmarshal([]byte(reqs[1].body), &body)
	if _, hasID := body["id"]; hasID {
		t.Errorf("id sent while update_in_place off: %v", body)
	}
	if _, err := ApplyAction(Action{Kind: ActionAck, Camera: "front_door", ReviewID: "rev-chan"}, "ntfy"); err != nil {
		t.Fatal(err)
	}
	if got := len(cap.all()); got != 2 {
		t.Errorf("requests = %d, want no ack sync while update_in_place off", got)
	}
}

func TestTelegramCustomActionButtons(t *testing.T) {
	setupActions(t)
	profile := models.Telegram{
		ButtonsEnabled: true,
		ActionButtons:  []string{ActionAck, ActionSnooze, ActionSilenceAll},
	}
	ev := actionEvent()
	got := keyboardData(t, profile, ev)
	want := []string{"fn1:a:rev-chan", "fn1:m:c:30m:front_door", "fn1:m:g:1h"}
	if strings.Join(got, ",") != strings.Join(want, ",") {
		t.Errorf("custom keyboard = %v, want %v", got, want)
	}
	// fn1 ack + snooze taps apply through the model.
	cb, err := parseTelegramCallback("fn1:a:rev-chan")
	if err != nil {
		t.Fatal(err)
	}
	toast, kb := applyTelegramCallback(cb)
	if !IsAcked("rev-chan") || kb == nil || !strings.Contains(toast, "已确认") {
		t.Errorf("ack tap toast=%q kb=%v acked=%v", toast, kb, IsAcked("rev-chan"))
	}
	cb, err = parseTelegramCallback("fn1:m:c:30m:front_door")
	if err != nil {
		t.Fatal(err)
	}
	applyTelegramCallback(cb)
	if muted, until := IsMuted("front_door"); !muted || until.Sub(until.Add(-30*time.Minute)) != 30*time.Minute {
		t.Errorf("snooze mute = %v %v", muted, until)
	}
}
