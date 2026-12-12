package apiv1

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
	"github.com/izerok/frigate-notify-plus/notifier"
)

func setupActionAPI(t *testing.T) {
	t.Helper()
	origAlerts := config.ConfigData.Alerts
	origFile := config.ConfigFile
	config.ConfigFile = t.TempDir() + "/config.yml"
	config.ConfigData.Alerts.Actions.CallbackBaseURL = "http://192.0.2.10:8000"
	config.ConfigData.Alerts.Ntfy = []models.Ntfy{{
		AlertCommon: models.AlertCommon{Enabled: false}, Server: "http://ntfy.test", Topic: "alerts",
		ActionsEnabled: models.BoolPtr(true),
	}}
	notifier.SetActionsStateDir(t.TempDir())
	notifier.LoadMutes()
	notifier.ClearHistory()
	actionRateMu.Lock()
	actionRateHits = map[string][]time.Time{}
	actionRateMu.Unlock()
	t.Cleanup(func() {
		config.ConfigData.Alerts = origAlerts
		config.ConfigFile = origFile
		notifier.SetActionsStateDir("")
		notifier.ClearHistory()
	})
}

func TestPostActionCallback(t *testing.T) {
	setupActionAPI(t)
	token, err := notifier.SignActionToken(notifier.Action{
		Kind: notifier.ActionAck, Camera: "front_door", ReviewID: "rev-api", Via: "ntfy",
	})
	if err != nil {
		t.Fatal(err)
	}

	// CORS preflight.
	req := httptest.NewRequest(http.MethodOptions, "/api/v1/actions/callback", nil)
	rec := httptest.NewRecorder()
	PostActionCallback(rec, req)
	if rec.Code != http.StatusNoContent || rec.Header().Get("Access-Control-Allow-Origin") != "*" {
		t.Errorf("preflight = %d %q", rec.Code, rec.Header().Get("Access-Control-Allow-Origin"))
	}

	// Missing token.
	req = httptest.NewRequest(http.MethodPost, "/api/v1/actions/callback", nil)
	rec = httptest.NewRecorder()
	PostActionCallback(rec, req)
	if rec.Code != http.StatusUnauthorized {
		t.Errorf("missing token = %d", rec.Code)
	}

	// Valid token via header.
	req = httptest.NewRequest(http.MethodPost, "/api/v1/actions/callback", nil)
	req.Header.Set("X-FN-Action-Token", token)
	rec = httptest.NewRecorder()
	PostActionCallback(rec, req)
	if rec.Code != http.StatusOK {
		t.Fatalf("callback = %d %s", rec.Code, rec.Body.String())
	}
	var body struct {
		OK    bool `json:"ok"`
		State struct {
			Acked bool   `json:"acked"`
			State string `json:"state"`
		} `json:"state"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &body); err != nil || !body.OK || !body.State.Acked {
		t.Errorf("callback body = %s err=%v", rec.Body.String(), err)
	}
	if !notifier.IsAcked("rev-api") {
		t.Error("ack not applied")
	}

	// Tampered token.
	req = httptest.NewRequest(http.MethodPost, "/api/v1/actions/callback", strings.NewReader(`{"token":"x.y"}`))
	rec = httptest.NewRecorder()
	PostActionCallback(rec, req)
	if rec.Code != http.StatusUnauthorized {
		t.Errorf("tampered token = %d", rec.Code)
	}
}

func TestGetActionsStatus(t *testing.T) {
	setupActionAPI(t)
	req := httptest.NewRequest(http.MethodGet, "/api/v1/actions/status", nil)
	rec := httptest.NewRecorder()
	GetActionsStatus(rec, req)
	if rec.Code != http.StatusOK {
		t.Fatalf("status = %d", rec.Code)
	}
	var body struct {
		CallbackURL string `json:"callback_url"`
		SecretReady bool   `json:"secret_ready"`
		Channels    map[string]struct {
			ActionsEnabled int  `json:"actions_enabled"`
			ButtonsReady   bool `json:"buttons_ready"`
		} `json:"channels"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &body); err != nil {
		t.Fatal(err)
	}
	if body.CallbackURL != "http://192.0.2.10:8000/api/v1/actions/callback" || !body.SecretReady {
		t.Errorf("status = %+v", body)
	}
	if !body.Channels["ntfy"].ButtonsReady || body.Channels["ntfy"].ActionsEnabled != 1 {
		t.Errorf("ntfy channel = %+v", body.Channels["ntfy"])
	}
}
