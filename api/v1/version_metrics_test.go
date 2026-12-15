package apiv1

import (
	"context"
	"errors"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
	"github.com/izerok/frigate-notify-plus/notifier"
)

func withGeneral(t *testing.T, g models.General) {
	t.Helper()
	old := config.ConfigData.Alerts.General
	config.ConfigData.Alerts.General = g
	t.Cleanup(func() { config.ConfigData.Alerts.General = old })
}

func TestVersionCheckCacheAndThrottle(t *testing.T) {
	withGeneral(t, models.General{}) // unset = on
	ResetUpdateCheckForTest()
	calls := 0
	oldFetch, oldNow := updateFetch, updateNow
	now := time.Date(2026, 12, 12, 10, 0, 0, 0, time.UTC)
	updateNow = func() time.Time { return now }
	updateFetch = func(ctx context.Context, url string) (string, string, error) {
		calls++
		return "v9.9.9", "https://example.com/releases/v9.9.9", nil
	}
	t.Cleanup(func() { updateFetch, updateNow = oldFetch, oldNow; ResetUpdateCheckForTest() })

	out, err := GetVersionCheck(context.Background(), &VersionCheckInput{})
	if err != nil {
		t.Fatal(err)
	}
	if !out.Body.Enabled || !out.Body.UpdateAvailable || out.Body.Latest != "v9.9.9" {
		t.Fatalf("check = %+v", out.Body)
	}
	// Second call inside the TTL is served from cache.
	if _, err := GetVersionCheck(context.Background(), &VersionCheckInput{}); err != nil {
		t.Fatal(err)
	}
	if calls != 1 {
		t.Fatalf("fetch calls = %d, want 1 (cached)", calls)
	}
	// After the TTL it refreshes.
	now = now.Add(updateCheckTTL + time.Minute)
	if _, err := GetVersionCheck(context.Background(), &VersionCheckInput{}); err != nil {
		t.Fatal(err)
	}
	if calls != 2 {
		t.Fatalf("fetch calls = %d, want 2 after TTL", calls)
	}
}

func TestVersionCheckFailureSilentAndDisabled(t *testing.T) {
	ResetUpdateCheckForTest()
	calls := 0
	oldFetch, oldNow := updateFetch, updateNow
	now := time.Date(2026, 12, 12, 10, 0, 0, 0, time.UTC)
	updateNow = func() time.Time { return now }
	updateFetch = func(ctx context.Context, url string) (string, string, error) {
		calls++
		return "", "", errors.New("network down")
	}
	t.Cleanup(func() { updateFetch, updateNow = oldFetch, oldNow; ResetUpdateCheckForTest() })

	withGeneral(t, models.General{})
	out, err := GetVersionCheck(context.Background(), &VersionCheckInput{})
	if err != nil {
		t.Fatal(err)
	}
	if out.Body.UpdateAvailable || out.Body.Latest != "" {
		t.Fatalf("failed check must be silent: %+v", out.Body)
	}
	// Retry throttle: immediate second call does not refetch.
	if _, err := GetVersionCheck(context.Background(), &VersionCheckInput{}); err != nil {
		t.Fatal(err)
	}
	if calls != 1 {
		t.Fatalf("fetch calls = %d, want 1 (retry throttle)", calls)
	}

	// Disabled: no outbound call at all.
	ResetUpdateCheckForTest()
	off := false
	withGeneral(t, models.General{UpdateCheckEnabled: &off})
	out, err = GetVersionCheck(context.Background(), &VersionCheckInput{})
	if err != nil {
		t.Fatal(err)
	}
	if out.Body.Enabled || calls != 1 {
		t.Fatalf("disabled check fetched or reports enabled: %+v calls=%d", out.Body, calls)
	}
}

func TestMetricsEndpointGateAndShape(t *testing.T) {
	notifier.ResetMetricsForTest()
	// One sent dispatch + one suppression through the ledger funnel.
	notifier.RecordHistory(models.Event{Camera: "front_door"}, []string{"webhook"}, false, false)
	notifier.RecordMutedDropReason(models.Event{Camera: "front_door"}, time.Now().Add(time.Hour), notifier.ReasonQuietGlobal)

	// Default off: 404.
	withGeneral(t, models.General{})
	rec := httptest.NewRecorder()
	GetMetrics(rec, httptest.NewRequest("GET", "/metrics", nil))
	if rec.Code != http.StatusNotFound {
		t.Fatalf("metrics off = %d, want 404", rec.Code)
	}

	on := true
	withGeneral(t, models.General{MetricsEnabled: &on})
	rec = httptest.NewRecorder()
	GetMetrics(rec, httptest.NewRequest("GET", "/metrics", nil))
	if rec.Code != 200 {
		t.Fatalf("metrics on = %d", rec.Code)
	}
	body := rec.Body.String()
	for _, want := range []string{
		"# TYPE fn_notifications_total counter",
		`fn_notifications_total{decision="sent",reason=""} 1`,
		`fn_notifications_total{decision="suppressed",reason="quiet_global"} 1`,
		`fn_suppressed_total{reason="quiet_global"} 1`,
		"fn_frigate_up ",
		"fn_mqtt_up ",
		`fn_build_info{version="`,
	} {
		if !strings.Contains(body, want) {
			t.Errorf("metrics body missing %q:\n%s", want, body)
		}
	}
	if strings.Contains(body, "front_door") {
		t.Errorf("metrics must not carry camera labels:\n%s", body)
	}
}
