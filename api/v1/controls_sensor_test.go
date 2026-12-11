package apiv1

import (
	"bytes"
	"encoding/json"
	"net/http"
	"path/filepath"
	"testing"

	"github.com/danielgtaylor/huma/v2/humatest"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/controls"
)

// TestSensorEndpoints covers the v0.2.0 WS-C motion-sensor endpoints:
// list with reset period, enable/hide, reset validation.
func TestSensorEndpoints(t *testing.T) {
	config.ConfigFile = filepath.Join(t.TempDir(), "config.yml")
	controls.LoadSwitches()
	controls.EnsureCameraSwitch("front_door")
	_, api := humatest.New(t)
	Registerv1Routes(api)

	resp := api.Get("/api/v1/controls/sensors")
	if resp.Code != http.StatusOK {
		t.Fatalf("list sensors: HTTP %d (%s)", resp.Code, resp.Body.String())
	}
	var list struct {
		Sensors      []controls.MotionSensor `json:"sensors"`
		ResetSeconds int                     `json:"reset_seconds"`
	}
	if err := json.Unmarshal(resp.Body.Bytes(), &list); err != nil {
		t.Fatal(err)
	}
	if len(list.Sensors) != 1 || list.Sensors[0].Enabled || list.ResetSeconds != 60 {
		t.Fatalf("sensor list wrong: %s", resp.Body.String())
	}

	resp = api.Post("/api/v1/controls/sensors/front_door/enabled", bytes.NewReader([]byte(`{"enabled":true}`)))
	if resp.Code != http.StatusAccepted {
		t.Fatalf("enable sensor: HTTP %d (%s)", resp.Code, resp.Body.String())
	}
	var sensor controls.MotionSensor
	if err := json.Unmarshal(resp.Body.Bytes(), &sensor); err != nil {
		t.Fatal(err)
	}
	if !sensor.Enabled || sensor.AID < 100 {
		t.Fatalf("enabled sensor wrong: %+v", sensor)
	}

	resp = api.Post("/api/v1/controls/sensors/front_door/homekit-hidden", bytes.NewReader([]byte(`{"hidden":true}`)))
	if resp.Code != http.StatusAccepted {
		t.Fatalf("hide sensor: HTTP %d (%s)", resp.Code, resp.Body.String())
	}
	resp = api.Post("/api/v1/controls/sensors/nope/homekit-hidden", bytes.NewReader([]byte(`{"hidden":true}`)))
	if resp.Code != http.StatusNotFound {
		t.Fatalf("hide unknown sensor: HTTP %d, want 404", resp.Code)
	}

	resp = api.Put("/api/v1/controls/sensors/reset", bytes.NewReader([]byte(`{"seconds":120}`)))
	if resp.Code != http.StatusAccepted {
		t.Fatalf("put reset: HTTP %d (%s)", resp.Code, resp.Body.String())
	}
	if controls.MotionResetSeconds() != 120 {
		t.Fatalf("reset seconds = %d, want 120", controls.MotionResetSeconds())
	}
	resp = api.Put("/api/v1/controls/sensors/reset", bytes.NewReader([]byte(`{"seconds":0}`)))
	if resp.Code != http.StatusUnprocessableEntity {
		t.Fatalf("reset 0: HTTP %d, want 422", resp.Code)
	}
	// Restore defaults for other tests sharing the store.
	_ = controls.SetMotionResetSeconds(60)
	_, _ = controls.SetSensorEnabled("front_door", false)
}
