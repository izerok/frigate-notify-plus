package config

import (
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/izerok/frigate-notify-plus/models"
)

// Regression: startup_check.attempts is documented with minimum 1, but
// the probe loop ran max-1 times, so attempts=1 never probed and
// always failed validation ("Max attempts reached") even with Frigate
// reachable — the app could not start at all with that config.
func TestStartupCheckAttemptsOneReachable(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/api/version" {
			_, _ = w.Write([]byte("0.18.4"))
			return
		}
		http.NotFound(w, r)
	}))
	defer srv.Close()

	cfg := Config{Frigate: models.Frigate{
		Server:       srv.URL,
		StartupCheck: models.StartupCheck{Attempts: 1, Interval: 1},
	}}
	if errs := cfg.validateFrigateServer(false); len(errs) != 0 {
		t.Fatalf("attempts=1 with reachable Frigate must pass, got %v", errs)
	}
	if Internal.Status.Frigate.API != "ok" {
		t.Fatalf("status = %q, want ok", Internal.Status.Frigate.API)
	}
}

func TestStartupCheckAttemptsOneUnreachable(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {}))
	url := srv.URL
	srv.Close() // nothing listening now

	cfg := Config{Frigate: models.Frigate{
		Server:       url,
		StartupCheck: models.StartupCheck{Attempts: 1, Interval: 1},
	}}
	errs := cfg.validateFrigateServer(false)
	if len(errs) != 1 || !strings.Contains(errs[0], "Max attempts reached") {
		t.Fatalf("attempts=1 unreachable must fail once, got %v", errs)
	}
	if Internal.Status.Frigate.API != "unreachable" {
		t.Fatalf("status = %q, want unreachable (not overwritten to ok)", Internal.Status.Frigate.API)
	}
}
