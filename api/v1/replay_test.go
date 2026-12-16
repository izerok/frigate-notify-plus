package apiv1

import (
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"testing"

	"github.com/danielgtaylor/huma/v2/humatest"
	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
	"github.com/izerok/frigate-notify-plus/notifier"
)

// setupReplayAPI wires a mock Frigate (config validation probes it)
// and a small sent-history ledger for the preview to judge.
func setupReplayAPI(t *testing.T) (humatest.TestAPI, string) {
	t.Helper()
	frigate := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		_, _ = w.Write([]byte(`{"version":"0.18.0","success":true}`))
	}))
	t.Cleanup(frigate.Close)
	origConfig := config.ConfigData
	t.Cleanup(func() {
		config.ConfigData = origConfig
		notifier.ClearHistory()
	})
	config.ConfigData = config.Config{
		App: models.App{Mode: "reviews", API: models.API{Enabled: true, Port: 8000}},
		Frigate: models.Frigate{Server: frigate.URL,
			WebAPI: models.WebAPI{Enabled: true, Interval: 30}},
		Alerts: models.Alerts{Bark: []models.Bark{{
			AlertCommon: models.AlertCommon{Enabled: true},
			Server:      "https://api.day.app", DeviceKey: "test-key",
		}}},
	}
	notifier.ClearHistory()
	for i := 0; i < 12; i++ {
		ev := models.Event{Camera: "front_door", Label: "person", Zones: []string{"porch"}}
		ev.Extra.ReviewID = fmt.Sprintf("rev-replay-%d", i)
		notifier.RecordHistory(ev, []string{"bark"}, false, false)
	}
	_, api := humatest.New(t)
	Registerv1Routes(api)
	return api, frigate.URL
}

// formShapeConfig is a proposed config as the console form collects
// it when the loaded config never set the bark profile's filter
// lists or quiet bounds: empty text inputs collect as "" where the
// schema wants an array / an HH:MM time. This exact shape 422'd the
// replay preview (what-if box and save modal) in R19.
func formShapeConfig(frigateURL string) map[string]any {
	return map[string]any{
		"app": map[string]any{"mode": "reviews",
			"api": map[string]any{"enabled": true, "port": 8000}},
		"frigate": map[string]any{"server": frigateURL,
			"webapi": map[string]any{"enabled": true, "interval": 30}},
		"alerts": map[string]any{
			"quiet": map[string]any{"start": "", "end": ""},
			"bark": []any{map[string]any{
				"enabled": true, "server": "https://api.day.app",
				"device_key": "test-key",
				"filters": map[string]any{
					"cameras": "", "labels": "", "zones": "", "sublabels": "",
					"quiet": map[string]any{"start": "", "end": ""},
				},
			}},
		},
	}
}

func barkFilters(cfg map[string]any) map[string]any {
	return cfg["alerts"].(map[string]any)["bark"].([]any)[0].(map[string]any)["filters"].(map[string]any)
}

// The what-if box and the save modal send collectConfig() verbatim;
// the preview must judge that form shape instead of 422ing on the
// empty-string artifacts of unset fields.
func TestReplayPreviewAcceptsFormShape(t *testing.T) {
	api, frigateURL := setupReplayAPI(t)
	resp := api.Post("/api/v1/config/replay-preview", map[string]any{
		"config": formShapeConfig(frigateURL), "days": 7})
	if resp.Code != http.StatusOK {
		t.Fatalf("form-shape preview: got %d, want 200: %s", resp.Code, resp.Body.String())
	}
	var out struct {
		Preview struct {
			Sample int `json:"sample"`
		} `json:"preview"`
	}
	if err := json.Unmarshal(resp.Body.Bytes(), &out); err != nil {
		t.Fatal(err)
	}
	if out.Preview.Sample == 0 {
		t.Fatalf("preview judged no ledger entries: %s", resp.Body.String())
	}
}

// Tolerance covers only the empty-string artifacts. A non-empty
// string where a list belongs, or a malformed quiet bound, is a
// config a save would refuse, so the preview refuses it too.
func TestReplayPreviewRejectsTrulyInvalid(t *testing.T) {
	api, frigateURL := setupReplayAPI(t)

	cfg := formShapeConfig(frigateURL)
	barkFilters(cfg)["cameras"] = "front_door"
	resp := api.Post("/api/v1/config/replay-preview", map[string]any{
		"config": cfg, "days": 7})
	if resp.Code != http.StatusUnprocessableEntity {
		t.Fatalf("string cameras: got %d, want 422: %s", resp.Code, resp.Body.String())
	}

	cfg = formShapeConfig(frigateURL)
	barkFilters(cfg)["quiet"] = map[string]any{"start": "22:00", "end": "abc"}
	resp = api.Post("/api/v1/config/replay-preview", map[string]any{
		"config": cfg, "days": 7})
	if resp.Code != http.StatusUnprocessableEntity {
		t.Fatalf("malformed quiet end: got %d, want 422: %s", resp.Code, resp.Body.String())
	}

	cfg = formShapeConfig(frigateURL)
	barkFilters(cfg)["quiet"] = map[string]any{"start": "22:00", "end": "25:99"}
	resp = api.Post("/api/v1/config/replay-preview", map[string]any{
		"config": cfg, "days": 7})
	if resp.Code != http.StatusUnprocessableEntity {
		t.Fatalf("out-of-range quiet end: got %d, want 422: %s", resp.Code, resp.Body.String())
	}
}

// The save path keeps the strict schema: the same form shape that
// the preview tolerates is still refused by PUT /config, so preview
// tolerance never relaxes what can be saved. (The console now
// collects unset lists as [] and drops empty quiet bounds, so a
// real save no longer sends this shape.)
func TestPutConfigStillRejectsFormShape(t *testing.T) {
	api, frigateURL := setupReplayAPI(t)
	resp := api.Put("/api/v1/config", map[string]any{
		"config": formShapeConfig(frigateURL)})
	if resp.Code != http.StatusUnprocessableEntity {
		t.Fatalf("form-shape save: got %d, want 422: %s", resp.Code, resp.Body.String())
	}
}
