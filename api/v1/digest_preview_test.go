package apiv1

import (
	"encoding/json"
	"net/http"
	"strings"
	"testing"
	"time"

	"github.com/danielgtaylor/huma/v2/humatest"
	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
)

// TestPostDigestPreview: preview generates without sending, returns
// text/source/window/facts, caches repeats, and rejects bad indexes.
// The mock Frigate answers every path with the summarize payload, so
// the review list fails to parse and the summarize rung produces it.
func TestPostDigestPreview(t *testing.T) {
	bodies := setupGenAISummarizeRun(t)
	// Unique prompt busts the process-global 30s preview cache from any
	// earlier test in this process.
	config.ConfigData.Alerts.General.GenAI.Schedules[0].Prompt = "preview-test"
	_, api := humatest.New(t)
	Registerv1Routes(api)

	resp := api.Post("/api/v1/digest/preview", map[string]any{"index": 0})
	if resp.Code != http.StatusOK {
		t.Fatalf("expected HTTP 200, got %d: %s", resp.Code, resp.Body.String())
	}
	var preview struct {
		Text   string `json:"text"`
		Source string `json:"source"`
		Window string `json:"window"`
		Cached bool   `json:"cached"`
		Facts  *struct {
			Total int    `json:"total"`
			Basis string `json:"basis"`
		} `json:"facts"`
	}
	if err := json.Unmarshal(resp.Body.Bytes(), &preview); err != nil {
		t.Fatalf("preview body: %v (%s)", err, resp.Body.String())
	}
	if !strings.Contains(preview.Text, "定时总结测试") || preview.Source != "summarize" || preview.Window == "" {
		t.Errorf("preview = %+v, want summarize text/source/window", preview)
	}
	if preview.Facts == nil || preview.Facts.Basis != "ledger" {
		t.Errorf("preview facts = %+v, want ledger facts", preview.Facts)
	}
	if preview.Cached {
		t.Error("first preview should not be cached")
	}

	resp = api.Post("/api/v1/digest/preview", map[string]any{"index": 0})
	if resp.Code != http.StatusOK || !strings.Contains(resp.Body.String(), `"cached":true`) {
		t.Errorf("second preview = %d %s, want cached:true", resp.Code, resp.Body.String())
	}

	// Nothing was sent.
	select {
	case body := <-bodies:
		t.Errorf("preview sent a notification: %s", body)
	case <-time.After(200 * time.Millisecond):
	}

	resp = api.Post("/api/v1/digest/preview", map[string]any{"index": 99})
	if resp.Code != http.StatusUnprocessableEntity {
		t.Errorf("index 99: expected HTTP 422, got %d: %s", resp.Code, resp.Body.String())
	}
	config.ConfigData.Alerts.General.GenAI.Enabled = models.BoolPtr(false)
	resp = api.Post("/api/v1/digest/preview", map[string]any{"index": 0})
	if resp.Code != http.StatusUnprocessableEntity {
		t.Errorf("GenAI off: expected HTTP 422, got %d: %s", resp.Code, resp.Body.String())
	}
}
