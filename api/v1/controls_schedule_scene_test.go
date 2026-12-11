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

// TestScheduleAndSceneEndpoints covers the v0.2.0 WS-C endpoints:
// schedule replace/clear + validation, scene CRUD + activate +
// reflective state in the list.
func TestScheduleAndSceneEndpoints(t *testing.T) {
	config.ConfigFile = filepath.Join(t.TempDir(), "config.yml")
	controls.LoadSwitches()
	_, api := humatest.New(t)
	Registerv1Routes(api)

	// Schedule: set, read back on the switch, reject bad rules, 404.
	resp := api.Put("/api/v1/controls/schedule/global", bytes.NewReader([]byte(
		`{"rules":[{"days":[1,2,3,4,5],"time":"08:00","on":false},{"days":[1,2,3,4,5],"time":"18:00","on":true}]}`)))
	if resp.Code != http.StatusAccepted {
		t.Fatalf("put schedule: HTTP %d (%s)", resp.Code, resp.Body.String())
	}
	var sw struct {
		Schedules []controls.ScheduleRule  `json:"schedules"`
		Next      *controls.NextTransition `json:"next_transition"`
	}
	if err := json.Unmarshal(resp.Body.Bytes(), &sw); err != nil {
		t.Fatal(err)
	}
	if len(sw.Schedules) != 2 || sw.Next == nil {
		t.Fatalf("schedule response wrong: %s", resp.Body.String())
	}
	resp = api.Put("/api/v1/controls/schedule/global", bytes.NewReader([]byte(
		`{"rules":[{"days":[9],"time":"08:00","on":false}]}`)))
	if resp.Code != http.StatusUnprocessableEntity {
		t.Fatalf("bad day: HTTP %d, want 422", resp.Code)
	}
	resp = api.Put("/api/v1/controls/schedule/nope", bytes.NewReader([]byte(`{"rules":[]}`)))
	if resp.Code != http.StatusNotFound {
		t.Fatalf("unknown switch schedule: HTTP %d, want 404", resp.Code)
	}

	// Scene: create (global currently ON, action wants OFF -> inactive),
	// activate flips global OFF and the scene reads active.
	resp = api.Post("/api/v1/controls/scenes", bytes.NewReader([]byte(
		`{"name":"夜间","slug":"night","actions":[{"slug":"global","on":false}]}`)))
	if resp.Code != http.StatusCreated {
		t.Fatalf("create scene: HTTP %d (%s)", resp.Code, resp.Body.String())
	}
	var sc controls.Scene
	if err := json.Unmarshal(resp.Body.Bytes(), &sc); err != nil {
		t.Fatal(err)
	}
	if sc.Active {
		t.Fatal("scene reads active before activation")
	}
	resp = api.Post("/api/v1/controls/scenes/night/activate", bytes.NewReader([]byte(`{"source":"控制台"}`)))
	if resp.Code != http.StatusAccepted {
		t.Fatalf("activate: HTTP %d (%s)", resp.Code, resp.Body.String())
	}
	if err := json.Unmarshal(resp.Body.Bytes(), &sc); err != nil {
		t.Fatal(err)
	}
	if !sc.Active || controls.GlobalEnabled() {
		t.Fatalf("after activate: active=%v global=%v", sc.Active, controls.GlobalEnabled())
	}
	resp = api.Get("/api/v1/controls/scenes")
	if resp.Code != http.StatusOK {
		t.Fatalf("list scenes: HTTP %d", resp.Code)
	}
	var list struct {
		Scenes []controls.Scene `json:"scenes"`
	}
	if err := json.Unmarshal(resp.Body.Bytes(), &list); err != nil {
		t.Fatal(err)
	}
	if len(list.Scenes) != 1 || !list.Scenes[0].Active {
		t.Fatalf("scene list wrong: %s", resp.Body.String())
	}
	// Update, hide, delete, 404s.
	resp = api.Put("/api/v1/controls/scenes/night", bytes.NewReader([]byte(
		`{"name":"夜间模式","actions":[{"slug":"global","on":true}]}`)))
	if resp.Code != http.StatusAccepted {
		t.Fatalf("update scene: HTTP %d (%s)", resp.Code, resp.Body.String())
	}
	resp = api.Post("/api/v1/controls/scenes/night/homekit-hidden", bytes.NewReader([]byte(`{"hidden":true}`)))
	if resp.Code != http.StatusAccepted {
		t.Fatalf("hide scene: HTTP %d (%s)", resp.Code, resp.Body.String())
	}
	resp = api.Delete("/api/v1/controls/scenes/night")
	if resp.Code != http.StatusAccepted {
		t.Fatalf("delete scene: HTTP %d", resp.Code)
	}
	resp = api.Post("/api/v1/controls/scenes/night/activate", bytes.NewReader([]byte(`{}`)))
	if resp.Code != http.StatusNotFound {
		t.Fatalf("activate deleted scene: HTTP %d, want 404", resp.Code)
	}
}
