package apiv1

import (
	"bytes"
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/danielgtaylor/huma/v2/humatest"
	"github.com/izerok/frigate-notify-plus/config"
)

// Round 6 W1 (trust & error recovery): a save response must mean the
// config is on disk and live, a stale editor must get a 409 instead of
// silently overwriting, and a write failure must come back as an error
// with the previous config still running.

func trustBaseline(t *testing.T) (restore func()) {
	t.Helper()
	origCfg := config.ConfigData
	origFile := config.ConfigFile
	config.ConfigData = config.Config{}
	config.ConfigData.Frigate.Server = "http://192.0.2.10:5000"
	return func() {
		config.ConfigData = origCfg
		config.ConfigFile = origFile
	}
}

func putConfigBody(server, extra string) []byte {
	return []byte(fmt.Sprintf(`{"config":{"frigate":{"server":%q},"alerts":{}},`+
		`"skipvalidate":true,"skipbackup":true%s}`, server, extra))
}

func TestPutConfigStaleBaseVersionConflicts(t *testing.T) {
	defer trustBaseline(t)()
	config.ConfigFile = filepath.Join(t.TempDir(), "config.yml")
	_, api := humatest.New(t)
	Registerv1Routes(api)

	resp := api.Put("/api/v1/config", bytes.NewReader(
		putConfigBody("http://192.0.2.99:5000", `,"base_version":"stale-token"`)))
	if resp.Code != http.StatusConflict {
		t.Fatalf("stale base_version PUT = %d, want 409: %s", resp.Code, resp.Body.String())
	}
	if got := config.ConfigData.Frigate.Server; got != "http://192.0.2.10:5000" {
		t.Errorf("conflicting save changed running config to %q", got)
	}
	if _, err := os.Stat(config.ConfigFile); !os.IsNotExist(err) {
		t.Errorf("conflicting save wrote the config file (stat err = %v)", err)
	}
}

func TestPutConfigMatchingBaseVersionSavesSynchronously(t *testing.T) {
	defer trustBaseline(t)()
	config.ConfigFile = filepath.Join(t.TempDir(), "config.yml")
	_, api := humatest.New(t)
	Registerv1Routes(api)

	base := config.CurrentVersion()
	resp := api.Put("/api/v1/config", bytes.NewReader(putConfigBody(
		"http://192.0.2.20:5000", fmt.Sprintf(`,"base_version":%q`, base))))
	if resp.Code != http.StatusAccepted {
		t.Fatalf("matching base_version PUT = %d, want 202: %s", resp.Code, resp.Body.String())
	}
	// No polling: when the response returns, disk and runtime already
	// hold the new config (the old goroutine raced the UI re-read).
	data, err := os.ReadFile(config.ConfigFile)
	if err != nil {
		t.Fatalf("config file not written before response: %v", err)
	}
	if !strings.Contains(string(data), "192.0.2.20") {
		t.Errorf("config file does not hold the saved server:\n%s", data)
	}
	if got := config.ConfigData.Frigate.Server; got != "http://192.0.2.20:5000" {
		t.Errorf("running config = %q, want the saved one", got)
	}
	var body struct {
		Version string `json:"version"`
	}
	if err := json.Unmarshal(resp.Body.Bytes(), &body); err != nil || body.Version == "" {
		t.Fatalf("PUT response carries no version token: %s", resp.Body.String())
	}
	if body.Version != config.CurrentVersion() {
		t.Errorf("response version %q != current version %q", body.Version, config.CurrentVersion())
	}
	if body.Version == base {
		t.Errorf("version token did not change after save")
	}
	// GET hands out the same token for the next edit.
	get := api.Get("/api/v1/config")
	var getBody struct {
		Version string `json:"version"`
	}
	if err := json.Unmarshal(get.Body.Bytes(), &getBody); err != nil || getBody.Version != body.Version {
		t.Errorf("GET version = %q, want %q", getBody.Version, body.Version)
	}
}

func TestPutConfigForceOverwritesStaleBase(t *testing.T) {
	defer trustBaseline(t)()
	config.ConfigFile = filepath.Join(t.TempDir(), "config.yml")
	_, api := humatest.New(t)
	Registerv1Routes(api)

	resp := api.Put("/api/v1/config", bytes.NewReader(putConfigBody(
		"http://192.0.2.30:5000", `,"base_version":"stale-token","force":true`)))
	if resp.Code != http.StatusAccepted {
		t.Fatalf("forced PUT = %d, want 202: %s", resp.Code, resp.Body.String())
	}
	if got := config.ConfigData.Frigate.Server; got != "http://192.0.2.30:5000" {
		t.Errorf("forced save did not apply, running = %q", got)
	}
}

func TestPutConfigWithoutBaseVersionStillSaves(t *testing.T) {
	defer trustBaseline(t)()
	config.ConfigFile = filepath.Join(t.TempDir(), "config.yml")
	_, api := humatest.New(t)
	Registerv1Routes(api)

	// Legacy clients that send no token keep working (zero migration).
	resp := api.Put("/api/v1/config", bytes.NewReader(
		putConfigBody("http://192.0.2.40:5000", "")))
	if resp.Code != http.StatusAccepted {
		t.Fatalf("legacy PUT = %d, want 202: %s", resp.Code, resp.Body.String())
	}
}

func TestPutConfigWriteFailureReturnsErrorAndKeepsOldConfig(t *testing.T) {
	defer trustBaseline(t)()
	// A path inside a directory that does not exist: the write fails
	// the way a full/read-only disk would, deterministically.
	config.ConfigFile = filepath.Join(t.TempDir(), "missing-dir", "config.yml")
	_, api := humatest.New(t)
	Registerv1Routes(api)

	resp := api.Put("/api/v1/config", bytes.NewReader(
		putConfigBody("http://192.0.2.50:5000", "")))
	if resp.Code != http.StatusInternalServerError {
		t.Fatalf("unwritable PUT = %d, want 500: %s", resp.Code, resp.Body.String())
	}
	if !strings.Contains(resp.Body.String(), "config save failed") {
		t.Errorf("500 body does not say the save failed: %s", resp.Body.String())
	}
	if got := config.ConfigData.Frigate.Server; got != "http://192.0.2.10:5000" {
		t.Errorf("failed save still went live: running = %q", got)
	}
}

func fakeFrigate(t *testing.T) string {
	t.Helper()
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/api/version" {
			_, _ = w.Write([]byte("0.18.2"))
			return
		}
		http.NotFound(w, r)
	}))
	t.Cleanup(srv.Close)
	return srv.URL
}

func trustYAML(server string) string {
	return fmt.Sprintf("app:\n  mode: reviews\nfrigate:\n  server: %s\n  webapi:\n    enabled: true\n    interval: 30\nalerts:\n  general:\n    title: Test\n  webhook:\n    - enabled: true\n      server: http://192.0.2.20/hook\n", server)
}

func TestPutConfigYAMLStaleVersionConflicts(t *testing.T) {
	defer trustBaseline(t)()
	config.ConfigFile = filepath.Join(t.TempDir(), "config.yml")
	yamlBody := trustYAML(fakeFrigate(t))
	req := httptest.NewRequest(http.MethodPut, "/api/v1/config/yaml", strings.NewReader(yamlBody))
	req.Header.Set("X-Config-Version", "stale-token")
	rec := httptest.NewRecorder()
	PutConfigYAML(rec, req)
	if rec.Code != http.StatusConflict {
		t.Fatalf("stale YAML PUT = %d, want 409: %s", rec.Code, rec.Body.String())
	}
	if got := config.ConfigData.Frigate.Server; got != "http://192.0.2.10:5000" {
		t.Errorf("conflicting YAML save changed running config to %q", got)
	}
}

func TestPutConfigYAMLWriteFailureReturnsError(t *testing.T) {
	defer trustBaseline(t)()
	config.ConfigFile = filepath.Join(t.TempDir(), "missing-dir", "config.yml")
	yamlBody := trustYAML(fakeFrigate(t))
	req := httptest.NewRequest(http.MethodPut, "/api/v1/config/yaml", strings.NewReader(yamlBody))
	rec := httptest.NewRecorder()
	PutConfigYAML(rec, req)
	if rec.Code != http.StatusInternalServerError {
		t.Fatalf("unwritable YAML PUT = %d, want 500: %s", rec.Code, rec.Body.String())
	}
	if got := config.ConfigData.Frigate.Server; got != "http://192.0.2.10:5000" {
		t.Errorf("failed YAML save still went live: running = %q", got)
	}
}
