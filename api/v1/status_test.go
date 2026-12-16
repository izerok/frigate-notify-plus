package apiv1

import (
	"encoding/json"
	"net/http"
	"testing"
	"time"

	"github.com/danielgtaylor/huma/v2/humatest"
)

func TestGetStatus(t *testing.T) {
	_, api := humatest.New(t)

	Registerv1Routes(api)

	resp := api.Get("/api/v1/status")

	if resp.Code != http.StatusOK {
		t.Error("Expected HTTP 200, got ", resp.Code)
	}
	// Server clock for the quiet-hours timezone line (r18): present,
	// parseable, and offset-consistent with its own timestamp.
	var body struct {
		Status struct {
			ServerTime            time.Time `json:"server_time"`
			ServerTimezone        string    `json:"server_timezone"`
			ServerTZOffsetMinutes int       `json:"server_tz_offset_minutes"`
		} `json:"status"`
	}
	if err := json.Unmarshal(resp.Body.Bytes(), &body); err != nil {
		t.Fatal(err)
	}
	st := body.Status
	if st.ServerTime.IsZero() || st.ServerTimezone == "" {
		t.Errorf("server clock missing: %+v", st)
	}
	if _, offset := st.ServerTime.Zone(); offset/60 != st.ServerTZOffsetMinutes {
		t.Errorf("offset minutes = %d, timestamp offset = %d", st.ServerTZOffsetMinutes, offset/60)
	}
	if time.Since(st.ServerTime) > time.Minute {
		t.Errorf("server_time stale: %v", st.ServerTime)
	}
}
