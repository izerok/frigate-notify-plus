package apiv1

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/danielgtaylor/huma/v2/humatest"
	"github.com/izerok/frigate-notify-plus/models"
	"github.com/izerok/frigate-notify-plus/notifier"
)

func TestGetHistory(t *testing.T) {
	notifier.ClearHistory()
	defer notifier.ClearHistory()

	event := models.Event{Camera: "front_door", Label: "person", ID: "det-1"}
	event.Extra.ReviewID = "rev-1"
	event.Extra.GenAITitle = "Person walks across the patio"
	notifier.RecordHistory(event, []string{"telegram", "webhook"}, false, false)

	_, api := humatest.New(t)
	Registerv1Routes(api)

	resp := api.Get("/api/v1/history")
	if resp.Code != http.StatusOK {
		t.Fatalf("Expected HTTP 200, got %d", resp.Code)
	}
	var body struct {
		History []notifier.HistoryEntry `json:"history"`
	}
	if err := json.Unmarshal(resp.Body.Bytes(), &body); err != nil {
		t.Fatalf("Unable to decode history response: %v", err)
	}
	if len(body.History) != 1 {
		t.Fatalf("history len = %d, want 1", len(body.History))
	}
	if body.History[0].Camera != "front_door" || body.History[0].GenAITitle != "Person walks across the patio" {
		t.Errorf("history entry = %+v", body.History[0])
	}
}

func TestGetHistoryEmpty(t *testing.T) {
	notifier.ClearHistory()
	defer notifier.ClearHistory()

	_, api := humatest.New(t)
	Registerv1Routes(api)

	resp := api.Get("/api/v1/history")
	if resp.Code != http.StatusOK {
		t.Fatalf("Expected HTTP 200, got %d", resp.Code)
	}
	var body struct {
		History []notifier.HistoryEntry `json:"history"`
	}
	if err := json.Unmarshal(resp.Body.Bytes(), &body); err != nil {
		t.Fatalf("Unable to decode history response: %v", err)
	}
	if body.History == nil || len(body.History) != 0 {
		t.Errorf("history = %v, want an empty array", body.History)
	}
}

func TestGetHistoryFiltered(t *testing.T) {
	notifier.ClearHistory()
	defer notifier.ClearHistory()
	notifier.RecordHistory(models.Event{Camera: "front", Label: "person"}, []string{"telegram"}, false, false)
	notifier.RecordHistory(models.Event{Camera: "garage", Label: "car"}, []string{"webhook"}, false, false)
	notifier.RecordHistory(models.Event{Camera: "front", Label: "person"}, nil, false, false)

	_, api := humatest.New(t)
	Registerv1Routes(api)

	var body struct {
		History   []notifier.HistoryEntry `json:"history"`
		Total     int                     `json:"total"`
		Cameras   []string                `json:"cameras"`
		Providers []string                `json:"providers"`
		Retention int                     `json:"retention"`
	}
	resp := api.Get("/api/v1/history?camera=front&result=sent")
	if resp.Code != http.StatusOK {
		t.Fatalf("filtered: HTTP %d", resp.Code)
	}
	if err := json.Unmarshal(resp.Body.Bytes(), &body); err != nil {
		t.Fatal(err)
	}
	if body.Total != 1 || len(body.History) != 1 || body.History[0].Result != "sent" {
		t.Errorf("filtered body = %+v", body)
	}
	if len(body.Cameras) != 2 || len(body.Providers) != 2 || body.Retention != notifier.DefaultHistoryRetention {
		t.Errorf("facets/retention = %v %v %d", body.Cameras, body.Providers, body.Retention)
	}

	resp = api.Get("/api/v1/history?limit=1&offset=1")
	if err := json.Unmarshal(resp.Body.Bytes(), &body); err != nil {
		t.Fatal(err)
	}
	if body.Total != 3 || len(body.History) != 1 {
		t.Errorf("paged body total=%d len=%d, want 3/1", body.Total, len(body.History))
	}

	if resp := api.Get("/api/v1/history?result=bogus"); resp.Code == http.StatusOK {
		t.Errorf("bogus result: HTTP %d, want error", resp.Code)
	}
	if resp := api.Get("/api/v1/history?from=not-a-time"); resp.Code == http.StatusOK {
		t.Errorf("bogus from: HTTP %d, want error", resp.Code)
	}
}

func TestHistoryExport(t *testing.T) {
	notifier.ClearHistory()
	defer notifier.ClearHistory()
	ev := models.Event{Camera: "front", Label: "person", ID: "evt-1"}
	ev.Extra.GenAITitle = "有人在门口"
	notifier.RecordHistory(ev, []string{"telegram"}, false, false)

	for _, tc := range []struct{ format, wantCT, wantBody string }{
		{"json", "application/json", "有人在门口"},
		{"csv", "text/csv", "time,camera,result"},
	} {
		req := httptest.NewRequest(http.MethodGet, "/api/v1/history/export?format="+tc.format, nil)
		rec := httptest.NewRecorder()
		GetHistoryExport(rec, req)
		if rec.Code != http.StatusOK {
			t.Fatalf("%s export: HTTP %d", tc.format, rec.Code)
		}
		if ct := rec.Header().Get("Content-Type"); !strings.Contains(ct, tc.wantCT) {
			t.Errorf("%s export Content-Type = %q", tc.format, ct)
		}
		if cd := rec.Header().Get("Content-Disposition"); !strings.Contains(cd, "attachment") {
			t.Errorf("%s export Content-Disposition = %q", tc.format, cd)
		}
		if !strings.Contains(rec.Body.String(), tc.wantBody) {
			t.Errorf("%s export body missing %q: %s", tc.format, tc.wantBody, rec.Body.String())
		}
	}
	req := httptest.NewRequest(http.MethodGet, "/api/v1/history/export?format=xml", nil)
	rec := httptest.NewRecorder()
	GetHistoryExport(rec, req)
	if rec.Code != http.StatusBadRequest {
		t.Errorf("xml export: HTTP %d, want 400", rec.Code)
	}
}

func TestStatsDigestPreview(t *testing.T) {
	notifier.ClearHistory()
	defer notifier.ClearHistory()
	notifier.RecordHistory(models.Event{Camera: "front", Label: "person"}, []string{"telegram"}, false, false)
	_, api := humatest.New(t)
	Registerv1Routes(api)
	resp := api.Post("/api/v1/stats_digest/preview")
	if resp.Code != http.StatusOK {
		t.Fatalf("preview: HTTP %d", resp.Code)
	}
	var body struct {
		Text string `json:"text"`
	}
	if err := json.Unmarshal(resp.Body.Bytes(), &body); err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(body.Text, "通知统计") {
		t.Errorf("preview text = %q", body.Text)
	}
}
