package apiv1

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/izerok/frigate-notify-plus/auth"
	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/notifier"
)

func setupStateDir(t *testing.T) string {
	t.Helper()
	dir := t.TempDir()
	oldCfg, oldData, oldTpl := config.ConfigFile, config.DataDir, notifier.TemplateDir
	config.ConfigFile = filepath.Join(dir, "config.yml")
	config.DataDir = dir
	notifier.TemplateDir = filepath.Join(dir, "templates")
	t.Cleanup(func() {
		config.ConfigFile, config.DataDir, notifier.TemplateDir = oldCfg, oldData, oldTpl
		auth.ResetForTest()
	})
	if err := os.WriteFile(config.ConfigFile, []byte("app:\n  mode: mqtt\n"), 0644); err != nil {
		t.Fatal(err)
	}
	auth.ResetForTest()
	return dir
}

func TestBackupEndpoints(t *testing.T) {
	setupStateDir(t)
	out, err := PostBackupCreate(context.Background(), &struct{}{})
	if err != nil {
		t.Fatal(err)
	}
	name := out.Body.Backup.Name
	list, err := GetBackups(context.Background(), &struct{}{})
	if err != nil || len(list.Body.Backups) != 1 || list.Body.Retention != 20 {
		t.Fatalf("list = %+v, %v", list, err)
	}
	// Download.
	rec := httptest.NewRecorder()
	GetBackupDownload(rec, httptest.NewRequest("GET", "/api/v1/backups/download?name="+name, nil))
	if rec.Code != 200 || rec.Body.Len() == 0 {
		t.Fatalf("download = %d, %d bytes", rec.Code, rec.Body.Len())
	}
	// Restore of a backup whose config fails validation is rejected
	// before anything changes: current config.yml here is not a valid
	// full config, so restore must refuse.
	if _, err := PostBackupRestore(context.Background(), &BackupNameInput{Name: name}); err == nil {
		t.Fatal("restore of invalid-config backup accepted")
	}
	if _, err := DeleteBackup(context.Background(), &BackupNameInput{Name: name}); err != nil {
		t.Fatal(err)
	}
	list, _ = GetBackups(context.Background(), &struct{}{})
	if len(list.Body.Backups) != 0 {
		t.Fatalf("backups after delete = %v", list.Body.Backups)
	}
}

func TestAuthEndpoints(t *testing.T) {
	setupStateDir(t)
	rec := httptest.NewRecorder()
	GetAuthStatus(rec, httptest.NewRequest("GET", "/api/v1/auth/status", nil))
	var status map[string]interface{}
	if err := json.Unmarshal(rec.Body.Bytes(), &status); err != nil {
		t.Fatal(err)
	}
	if status["enabled"] != false {
		t.Fatalf("status = %v", status)
	}
	// Set password.
	rec = httptest.NewRecorder()
	PutAuthPassword(rec, httptest.NewRequest("PUT", "/api/v1/auth/password",
		strings.NewReader(`{"current":"","next":"correct horse battery"}`)))
	if rec.Code != 200 {
		t.Fatalf("set password = %d %s", rec.Code, rec.Body.String())
	}
	if !auth.Enabled() {
		t.Fatal("auth not enabled")
	}
	// Login wrong / right.
	rec = httptest.NewRecorder()
	req := httptest.NewRequest("POST", "/api/v1/auth/login", strings.NewReader(`{"password":"wrong password"}`))
	req.RemoteAddr = "192.0.2.1:1234"
	PostAuthLogin(rec, req)
	if rec.Code != 401 {
		t.Fatalf("wrong login = %d", rec.Code)
	}
	rec = httptest.NewRecorder()
	req = httptest.NewRequest("POST", "/api/v1/auth/login", strings.NewReader(`{"password":"correct horse battery"}`))
	req.RemoteAddr = "192.0.2.1:1234"
	PostAuthLogin(rec, req)
	if rec.Code != 200 {
		t.Fatalf("login = %d %s", rec.Code, rec.Body.String())
	}
	if !strings.Contains(rec.Header().Get("Set-Cookie"), "fn_session=") {
		t.Fatal("no session cookie")
	}
	// Disable requires current password.
	rec = httptest.NewRecorder()
	DeleteAuth(rec, httptest.NewRequest("DELETE", "/api/v1/auth",
		strings.NewReader(`{"current":"correct horse battery"}`)))
	if rec.Code != 200 || auth.Enabled() {
		t.Fatalf("disable = %d, enabled=%v", rec.Code, auth.Enabled())
	}
	_ = http.StatusOK
}

// Rehearsal + redacted export endpoints (v0.3.0 WS-D). The fixture
// config is not a valid full config, so rehearsal must report the
// blocker instead of claiming restorable; the redacted download must
// carry the redacted manifest and be refused by import/restore.
func TestBackupRehearseAndRedactedEndpoints(t *testing.T) {
	setupStateDir(t)
	out, err := PostBackupCreate(context.Background(), &struct{}{})
	if err != nil {
		t.Fatal(err)
	}
	name := out.Body.Backup.Name

	rep, err := PostBackupRehearse(context.Background(), &BackupNameInput{Name: name})
	if err != nil {
		t.Fatal(err)
	}
	if rep.Body.Report.Restorable {
		t.Fatal("rehearsal claims invalid-config backup is restorable")
	}
	found := false
	for _, b := range rep.Body.Report.Blockers {
		if b.Code == "config_invalid" {
			found = true
		}
	}
	if !found {
		t.Fatalf("blockers = %v", rep.Body.Report.Blockers)
	}
	if _, err := PostBackupRehearse(context.Background(), &BackupNameInput{Name: "nope.zip"}); err == nil {
		t.Fatal("rehearsal of missing backup accepted")
	}

	// Upload rehearsal (raw zip body) agrees and writes nothing.
	rec := httptest.NewRecorder()
	GetBackupDownload(rec, httptest.NewRequest("GET", "/api/v1/backups/download?name="+name, nil))
	archive := rec.Body.Bytes()
	rec = httptest.NewRecorder()
	PostBackupRehearseUpload(rec, httptest.NewRequest("POST", "/api/v1/backups/rehearse", strings.NewReader(string(archive))))
	if rec.Code != 200 || !strings.Contains(rec.Body.String(), `"restorable":false`) {
		t.Fatalf("upload rehearsal = %d %s", rec.Code, rec.Body.String())
	}

	// Redacted download: marked, renamed, and refused on import.
	rec = httptest.NewRecorder()
	GetBackupDownload(rec, httptest.NewRequest("GET", "/api/v1/backups/download?name="+name+"&redacted=1", nil))
	if rec.Code != 200 {
		t.Fatalf("redacted download = %d", rec.Code)
	}
	if cd := rec.Header().Get("Content-Disposition"); !strings.Contains(cd, "-redacted.zip") {
		t.Fatalf("redacted filename = %q", cd)
	}
	redacted := rec.Body.Bytes()
	rec = httptest.NewRecorder()
	PostBackupImport(rec, httptest.NewRequest("POST", "/api/v1/backups/import", strings.NewReader(string(redacted))))
	if rec.Code != 422 || !strings.Contains(rec.Body.String(), "redacted") {
		t.Fatalf("import of redacted = %d %s", rec.Code, rec.Body.String())
	}
}
