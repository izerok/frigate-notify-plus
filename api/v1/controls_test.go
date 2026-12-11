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

// TestPostControlHomeKitHidden covers the v0.1.9 hide endpoint: the flag
// round-trips through the switch list, and an unknown slug is a 404.
func TestPostControlHomeKitHidden(t *testing.T) {
	config.ConfigFile = filepath.Join(t.TempDir(), "config.yml")
	controls.LoadSwitches()
	_, api := humatest.New(t)
	Registerv1Routes(api)

	resp := api.Post("/api/v1/controls/global/homekit-hidden",
		bytes.NewReader([]byte(`{"hidden": true}`)))
	if resp.Code != http.StatusAccepted {
		t.Fatalf("hide global: HTTP %d, want 202 (%s)", resp.Code, resp.Body.String())
	}
	var one struct {
		HomeKitHidden bool   `json:"homekit_hidden"`
		HKSync        string `json:"hk_sync"`
	}
	if err := json.Unmarshal(resp.Body.Bytes(), &one); err != nil {
		t.Fatal(err)
	}
	if !one.HomeKitHidden {
		t.Fatalf("hide response homekit_hidden = false, want true (%s)", resp.Body.String())
	}

	resp = api.Get("/api/v1/controls")
	if resp.Code != http.StatusOK {
		t.Fatalf("list: HTTP %d, want 200", resp.Code)
	}
	var list struct {
		Switches []struct {
			Slug          string `json:"slug"`
			HomeKitHidden bool   `json:"homekit_hidden"`
		} `json:"switches"`
	}
	if err := json.Unmarshal(resp.Body.Bytes(), &list); err != nil {
		t.Fatal(err)
	}
	found := false
	for _, sw := range list.Switches {
		if sw.Slug == "global" {
			found = true
			if !sw.HomeKitHidden {
				t.Fatal("global in list reads visible after hide")
			}
		}
	}
	if !found {
		t.Fatal("global missing from switch list")
	}

	resp = api.Post("/api/v1/controls/global/homekit-hidden",
		bytes.NewReader([]byte(`{"hidden": false}`)))
	if resp.Code != http.StatusAccepted {
		t.Fatalf("unhide global: HTTP %d, want 202", resp.Code)
	}
	resp = api.Post("/api/v1/controls/nope/homekit-hidden",
		bytes.NewReader([]byte(`{"hidden": true}`)))
	if resp.Code != http.StatusNotFound {
		t.Fatalf("hide unknown: HTTP %d, want 404", resp.Code)
	}
}
