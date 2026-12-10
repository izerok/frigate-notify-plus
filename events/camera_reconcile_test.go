package events

import (
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"testing"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/controls"
)

// freshControlStore points the switch store at a temp dir with defaults
// (the events package cannot reuse the controls package's test helper).
func freshControlStore(t *testing.T) {
	t.Helper()
	config.ConfigFile = filepath.Join(t.TempDir(), "config.yml")
	controls.LoadSwitches()
}

// withFrigateServer points the live config at a test server for the
// duration of the test, then restores the previous value.
func withFrigateServer(t *testing.T, server string) {
	t.Helper()
	prev := config.ConfigData.Frigate.Server
	config.ConfigData.Frigate.Server = server
	t.Cleanup(func() { config.ConfigData.Frigate.Server = prev })
}

// TestReconcilePrunesGoneCamera is the regression test for the reported
// bug: a camera Frigate no longer reports must leave switches.json
// without anyone opening the console. The reconciler, not a console
// visit, drives the prune.
func TestReconcilePrunesGoneCamera(t *testing.T) {
	freshControlStore(t)
	controls.EnsureCameraSwitch("front_door")
	controls.EnsureCameraSwitch("old_cam")
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		_, _ = w.Write([]byte(`{"cameras":{"front_door":{"zones":{}}}}`))
	}))
	defer srv.Close()
	withFrigateServer(t, srv.URL)

	reconcileCameras()

	if _, ok := controls.GetSwitch("camera_front_door"); !ok {
		t.Fatal("live camera switch was pruned")
	}
	if _, ok := controls.GetSwitch("camera_old_cam"); ok {
		t.Fatal("gone camera switch was not pruned")
	}
}

// TestReconcileSkipsOnFailure: an unreachable Frigate, an unparsable
// response, or an empty camera list must never prune anything — a
// Frigate outage must not wipe the switches.
func TestReconcileSkipsOnFailure(t *testing.T) {
	freshControlStore(t)
	controls.EnsureCameraSwitch("front_door")

	// Unreachable server.
	withFrigateServer(t, "http://127.0.0.1:1")
	reconcileCameras()
	if _, ok := controls.GetSwitch("camera_front_door"); !ok {
		t.Fatal("unreachable Frigate pruned a camera switch")
	}

	// Malformed JSON.
	bad := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		_, _ = w.Write([]byte(`{not json`))
	}))
	defer bad.Close()
	withFrigateServer(t, bad.URL)
	reconcileCameras()
	if _, ok := controls.GetSwitch("camera_front_door"); !ok {
		t.Fatal("malformed Frigate response pruned a camera switch")
	}

	// Successful response with no cameras.
	empty := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		_, _ = w.Write([]byte(`{"cameras":{}}`))
	}))
	defer empty.Close()
	withFrigateServer(t, empty.URL)
	reconcileCameras()
	if _, ok := controls.GetSwitch("camera_front_door"); !ok {
		t.Fatal("empty camera list pruned a camera switch")
	}
}
