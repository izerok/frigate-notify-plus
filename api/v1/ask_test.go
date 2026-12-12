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
	"github.com/izerok/frigate-notify-plus/notifier"
)

func setupAskAPI(t *testing.T) humatest.TestAPI {
	t.Helper()
	origConfig := config.ConfigData
	t.Cleanup(func() {
		config.ConfigData = origConfig
		notifier.ClearHistory()
		askRateMu.Lock()
		askRateHits = map[string][]time.Time{}
		askRateMu.Unlock()
	})
	config.ConfigData = config.Config{
		Frigate: models.Frigate{Server: "http://127.0.0.1:1"},
	}
	notifier.ClearHistory()
	ev := models.Event{Camera: "garage", Label: "car"}
	ev.Extra.GenAITitle = "车辆驶入车库"
	notifier.RecordHistory(ev, []string{"webhook"}, false, false)
	_, api := humatest.New(t)
	Registerv1Routes(api)
	return api
}

func TestPostAskStructured(t *testing.T) {
	api := setupAskAPI(t)
	resp := api.Post("/api/v1/ask", map[string]any{
		"question": "昨晚车库？",
		"filters":  map[string]any{"camera": "garage"},
	})
	if resp.Code != http.StatusOK {
		t.Fatalf("status = %d body=%s", resp.Code, resp.Body.String())
	}
	var res notifier.AskResult
	if err := json.Unmarshal(resp.Body.Bytes(), &res); err != nil {
		t.Fatal(err)
	}
	if res.Source != notifier.AskSourceStructured || res.EntryCount != 1 ||
		res.Facts.Sent != 1 || !res.GenAIAvailable {
		t.Fatalf("ask result = %+v", res)
	}
	// Filter that matches nothing is a valid empty answer, not an error.
	resp = api.Post("/api/v1/ask", map[string]any{
		"filters": map[string]any{"camera": "nope"},
	})
	if resp.Code != http.StatusOK || !strings.Contains(resp.Body.String(), `"entry_count":0`) {
		t.Fatalf("empty ask = %d %s", resp.Code, resp.Body.String())
	}
}

func TestPostAskValidation(t *testing.T) {
	api := setupAskAPI(t)
	cases := []map[string]any{
		{"filters": map[string]any{"decision": "bogus"}},
		{"filters": map[string]any{"result": "bogus"}},
		{"filters": map[string]any{"from": "not-a-time"}},
		{"filters": map[string]any{"from": "2026-12-12T00:00:00Z", "to": "2026-12-11T00:00:00Z"}},
		{"lang": "fr"},
		{"question": strings.Repeat("问", askMaxQuestionLen+1)},
	}
	for i, body := range cases {
		resp := api.Post("/api/v1/ask", body)
		if resp.Code != http.StatusUnprocessableEntity {
			t.Errorf("case %d: status = %d body=%s", i, resp.Code, resp.Body.String())
		}
	}
}

func TestAskRateLimitDegrades(t *testing.T) {
	// Unit: the 11th attempt inside a minute is limited, other IPs not.
	askRateMu.Lock()
	askRateHits = map[string][]time.Time{}
	askRateMu.Unlock()
	now := time.Now()
	for i := 0; i < askGenAIRateLimit; i++ {
		if askRateLimited("192.0.2.1", now) {
			t.Fatalf("attempt %d limited early", i+1)
		}
	}
	if !askRateLimited("192.0.2.1", now) {
		t.Fatal("11th attempt not limited")
	}
	if askRateLimited("192.0.2.2", now) {
		t.Fatal("other IP limited by neighbour's budget")
	}
	if askRateLimited("192.0.2.1", now.Add(2*time.Minute)) {
		t.Fatal("budget did not refill after the window")
	}

	// Endpoint: a spent budget degrades to structured + rate_limited,
	// still HTTP 200 with facts and evidence.
	api := setupAskAPI(t)
	askRateMu.Lock()
	hits := make([]time.Time, askGenAIRateLimit)
	for i := range hits {
		hits[i] = time.Now()
	}
	// humatest builds requests with httptest.NewRequest, whose
	// default RemoteAddr is 127.0.0.1:12345.
	askRateHits["127.0.0.1"] = hits
	askRateMu.Unlock()
	resp := api.Post("/api/v1/ask", map[string]any{
		"question": "昨晚车库？", "use_genai": true,
		"filters": map[string]any{"camera": "garage"},
	})
	if resp.Code != http.StatusOK {
		t.Fatalf("rate-limited status = %d body=%s", resp.Code, resp.Body.String())
	}
	var res notifier.AskResult
	if err := json.Unmarshal(resp.Body.Bytes(), &res); err != nil {
		t.Fatal(err)
	}
	if res.Source != notifier.AskSourceStructured ||
		res.GenAIError != notifier.AskErrRateLimited || res.EntryCount != 1 {
		t.Fatalf("rate-limited result = %+v", res)
	}
}
